// Fast beam search reference implementation (Rust).
// `run()` は深さ D までの全アクションを 1 回で返す。ターン跨ぎの bookkeeping
// は持たず、呼び出し側で `Vec<BeamSearchAction>` をそのまま消費する設計。
//
// 使い方：
//   1. `BeamSearchState` / `BeamSearchAction` に問題固有フィールドを入れる
//   2. `BeamSearchState::load` で Vec 等を `clone_from` して realloc を避ける
//   3. `apply_action` を in-place 実装
//   4. `BeamSearch::evaluate` と `evaluate_diff` を実装（diff が無理なら 0.0 のまま）
//   5. `BeamSearch::run` の `possible_actions` 列挙部を問題に合わせて書く
//
// 依存：Cargo.toml にある `rand = "0.9.2"` と `rand_pcg = "0.9.0"` を使用。
//
// 本ファイルは `src/main.rs` にそのまま貼って動く骨組み。
// 状態・アクションの中身を書かないうちは探索しても何も起きないので注意。

use rand::Rng;
use rand::SeedableRng;
use rand_pcg::Pcg64Mcg;

const NEG_INF: f64 = f64::NEG_INFINITY;

// ---- 問題固有に書き換える部分 -------------------------------------------

/// ゲーム全体で共有する定数・乱数など
pub struct GameConst {
    pub rng: Pcg64Mcg,
    // 問題固有の定数
}

impl GameConst {
    pub fn new(seed: u64) -> Self {
        Self {
            rng: Pcg64Mcg::seed_from_u64(seed),
        }
    }
}

/// 盤面状態。Vec を持つなら `load` で `clone_from` を使うこと。
#[derive(Clone)]
pub struct BeamSearchState {
    /// Zobrist hash。`apply_action` 内で差分更新する（`BeamSearch.dedup_enabled=true` のとき必須）。
    /// 初期状態のハッシュを問題固有の初期化コードで設定すること。
    pub hash: u64,
    // 問題固有のフィールドをここに
}

impl BeamSearchState {
    pub fn new() -> Self {
        Self { hash: 0 }
    }

    /// `other` の内容で `self` を上書きする。
    /// **重要**：Vec 等は `self.vec.clone_from(&other.vec)` で容量を再利用する。
    /// `self.vec = other.vec.clone()` だと毎回 realloc が発生する。
    #[inline]
    pub fn load(&mut self, other: &Self) {
        self.hash = other.hash;
        // self.some_vec.clone_from(&other.some_vec);
        // self.scalar = other.scalar;
    }

    /// in-place でアクションを適用。clone は呼び出し側が必要なら行う。
    ///
    /// **Zobrist hash**：dedup を使うなら、変化したフィールドごとに
    /// `self.hash ^= ZOB_TABLE[old];` → `self.hash ^= ZOB_TABLE[new];` を呼ぶ。
    /// 忘れると duplicate が潰れず dedup が事実上無効になる。
    #[inline]
    pub fn apply_action(&mut self, _action: &BeamSearchAction) {
        // 問題固有
        // 例：
        // let old = self.grid[id];
        // let new = action.new_color;
        // self.hash ^= ZOB_CELL[id][old as usize];
        // self.hash ^= ZOB_CELL[id][new as usize];
        // self.grid[id] = new;
    }
}

/// ビームサーチでの 1 行動。サイズを小さく保つ（必要なら enum に圧縮）
#[derive(Clone)]
pub struct BeamSearchAction {
    // 問題固有
}

// ---- ここから下はテンプレート本体（通常書き換え不要） ------------------

/// 1 候補ぶんのメタデータ。経路復元用のバックポインタ + 評価値 2 種 + dedup 用 hash。
#[derive(Clone)]
pub struct Item {
    pub prev_depth: usize,
    pub prev_index: usize,
    pub prev_action: Option<BeamSearchAction>,

    /// 本物の評価値（pop 後の遷移などで使う）
    pub beam_value: f64,
    /// ソート/border 比較用の評価値（タイブレーク乱数入り）
    pub rand_value: f64,
    /// 子状態の Zobrist hash。turn-local dedup に使う。
    pub hash: u64,
}

impl Item {
    pub fn new() -> Self {
        Self {
            prev_depth: 0,
            prev_index: 0,
            prev_action: None,
            beam_value: 0.0,
            rand_value: 0.0,
            hash: 0,
        }
    }
}

/// 「連続 push → 一括 sort → 連続 pop」専用の疑似 priority queue。
///
/// 内部バッファは `2 * width`。`push_index` が末尾に達したときだけ
/// 一括ソートして先頭 `width` 個に切り詰める。`border` に
/// 「現在の下位 width 番目の値」を保持し、以降の push はそれ未満なら即棄却。
pub struct BeamSearchQueue {
    items: Vec<Item>,
    pop_index: usize,
    push_index: usize,
    width: usize,
    sorted: bool,
    border: f64,
}

impl BeamSearchQueue {
    pub fn new(width: usize) -> Self {
        Self {
            items: vec![Item::new(); 2 * width],
            pop_index: 0,
            push_index: 0,
            width,
            sorted: false,
            border: NEG_INF,
        }
    }

    pub fn init(&mut self) {
        self.pop_index = 0;
        self.push_index = 0;
        self.border = NEG_INF;
        self.sorted = false;
    }

    /// O(1) 棄却を含む push。success なら true。
    #[inline]
    pub fn push(&mut self, item: Item) -> bool {
        if self.push_index >= self.items.len() {
            self.sort(false);
        }
        if self.border > item.rand_value {
            // border 未満は確実に上位 width に入らない
            return false;
        }
        self.sorted = false;
        self.items[self.push_index] = item;
        self.push_index += 1;
        true
    }

    #[inline]
    pub fn pop(&mut self) -> Item {
        let ret = self.items[self.pop_index].clone();
        self.pop_index += 1;
        ret
    }

    /// 降順ソート。`use_beam_value = true` なら `beam_value`、false なら `rand_value`。
    pub fn sort(&mut self, use_beam_value: bool) {
        let end = self.push_index;
        if use_beam_value {
            self.items[..end]
                .sort_unstable_by(|a, b| b.beam_value.partial_cmp(&a.beam_value).unwrap());
        } else {
            self.items[..end]
                .sort_unstable_by(|a, b| b.rand_value.partial_cmp(&a.rand_value).unwrap());
        }
        if self.push_index > self.width {
            self.push_index = self.width;
            self.border = if use_beam_value {
                self.items[self.width - 1].beam_value
            } else {
                self.items[self.width - 1].rand_value
            };
        }
        self.sorted = true;
    }

    /// diff 評価値 v で上位 width に入る余地があるか
    #[inline]
    pub fn promising(&self, v: f64) -> bool {
        self.border <= v
    }

    #[inline]
    pub fn len(&self) -> usize {
        let m = self.width.min(self.push_index);
        m.saturating_sub(self.pop_index)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Turn-local dedup hash set。open addressing + epoch ベースの O(1) クリア。
///
/// `insert` は「このエントリが有効なのは `stamp[i] == epoch` のときだけ」というルール。
/// `clear()` は epoch を +1 するだけで全エントリを論理的に無効化する。
///
/// 各深さの pop 前に `clear()` し、pop ごとに `insert(item.hash)` で重複チェックする。
///
/// **epoch の型について**：`epoch` は `run()` 1 回の間に「深さの回数」= 高々 `self.depth`
/// しかインクリメントされない。実用的な beam search で `depth` が u32 の範囲を超えることは
/// ないので、wrap around は考えなくてよい。`run()` ごとに `TurnDedup` を新規作成していれば
/// 呼び出しをまたいでも 0 から再スタートする。
///
/// バッファ長は `min_cap` を繰り上げた **2 のべき乗** になる（`idx = h as usize & (len-1)`
/// で添字計算するため）。想定 push 数の 2-4 倍を渡しておくとロードファクタが下がる。
pub struct TurnDedup {
    keys: Vec<u64>,
    stamp: Vec<u32>,
    epoch: u32,
}

impl TurnDedup {
    pub fn with_capacity(min_cap: usize) -> Self {
        let cap = min_cap.next_power_of_two().max(1024);
        Self {
            keys: vec![0; cap],
            // stamp を 0 で埋めておくと、最初の clear() 後に epoch = 1 になった時点で
            // 全エントリが「有効でない」= 空扱いになる。初期化はこの 1 行で済む。
            stamp: vec![0; cap],
            epoch: 0,
        }
    }

    /// 全エントリを論理的に無効化する O(1) クリア。
    #[inline]
    pub fn clear(&mut self) {
        self.epoch += 1;
    }

    /// 新規挿入なら true、既に同じ hash があれば false（= 重複）。
    /// 線形探査で空 or 同値エントリを探す。
    #[inline]
    pub fn insert(&mut self, h: u64) -> bool {
        let mask = self.keys.len() - 1;
        let mut i = (h as usize) & mask;
        loop {
            if self.stamp[i] != self.epoch {
                // 空 or 期限切れエントリ → ここに挿入
                self.stamp[i] = self.epoch;
                self.keys[i] = h;
                return true;
            }
            if self.keys[i] == h {
                // 既に同じ hash が存在 → 重複
                return false;
            }
            // 衝突 → 次のスロットへ
            i = (i + 1) & mask;
        }
    }
}

/// beam search 本体。`run` を 1 回呼ぶと深さ `depth` まで探索し、
/// ルートから末端までのアクション列（長さ `depth`）を返す。
pub struct BeamSearch {
    pub default_width: usize,
    pub depth: usize,
    /// Zobrist hash を用いた turn-local dedup を有効化する。
    /// 有効化する前に `BeamSearchState::apply_action` で `hash` を差分更新すること。
    /// 初期状態の `hash` も呼び出し側で設定しておく。
    pub dedup_enabled: bool,
}

impl BeamSearch {
    pub fn new() -> Self {
        Self {
            default_width: 0,
            depth: 0,
            dedup_enabled: false,
        }
    }

    pub fn init(&mut self, width: usize, depth: usize) {
        self.default_width = width;
        self.depth = depth;
    }

    /// 盤面 `state` に対する評価値。高速化する場合は差分計算を検討。
    #[inline]
    pub fn evaluate(&self, _state: &BeamSearchState, _gc: &mut GameConst) -> f64 {
        0.0
    }

    /// アクション適用前に推定できる評価値差分。差分計算できない問題では 0 のまま。
    #[inline]
    pub fn evaluate_diff(
        &self,
        _state: &BeamSearchState,
        _action: &BeamSearchAction,
        _gc: &mut GameConst,
    ) -> f64 {
        0.0
    }

    /// 一気に深さ `depth` まで探索し、ルートから順に打つべき全アクションを返す。
    /// 長さは通常 `depth`。途中で候補が尽きて打ち切った場合はそこまで。
    pub fn run(
        &mut self,
        game_state: &BeamSearchState,
        gc: &mut GameConst,
    ) -> Vec<BeamSearchAction> {
        let mut queues: Vec<BeamSearchQueue> = (0..=self.depth)
            .map(|_| BeamSearchQueue::new(self.default_width))
            .collect();
        for q in queues.iter_mut() {
            q.init();
        }

        // survivors の item は全深さ分保持（経路復元で必要）
        let mut effective_items: Vec<Vec<Item>> =
            (0..=self.depth).map(|_| Vec::new()).collect();

        // state は "直前の深さ" だけ rolling 保持。最深部を超えたら消せる。
        let mut prev_states: Vec<BeamSearchState> = Vec::new();
        let mut curr_states: Vec<BeamSearchState>;

        // 各深さの pop フェーズで使う dedup（各深さの頭で clear する）。
        // 十分大きめの 2^k サイズで取ってロードファクタを抑える。
        let mut dedup = TurnDedup::with_capacity(self.default_width * 4);

        for d in 0..=self.depth {
            curr_states = Vec::with_capacity(self.default_width);
            effective_items[d] = Vec::with_capacity(self.default_width);

            if d == 0 {
                curr_states.push(game_state.clone());
                effective_items[d].push(Item::new());
            } else {
                queues[d].sort(true);
                if self.dedup_enabled {
                    dedup.clear();
                }
                while queues[d].len() > 0 {
                    let item = queues[d].pop();
                    // Zobrist hash で重複除去（ソート後 pop なので best-score 側が残る）
                    if self.dedup_enabled && !dedup.insert(item.hash) {
                        continue;
                    }
                    // 確定生存候補なので親から clone してアクション適用
                    let mut now_state = prev_states[item.prev_index].clone();
                    if let Some(action) = &item.prev_action {
                        now_state.apply_action(action);
                    }
                    curr_states.push(now_state);
                    effective_items[d].push(item);
                }
            }

            // 候補ゼロ：深さを縮めて終了
            if effective_items[d].is_empty() {
                eprintln!("WARN: bs.depth changed {} -> {}", self.depth, d);
                self.depth = d;
            }
            if d == self.depth {
                break;
            }

            // 試行用スクラッチ state。ループ中は再アロケーションしない。
            let mut scratch = BeamSearchState::new();

            for i in 0..curr_states.len() {
                let now_state = &curr_states[i];

                // === 問題固有：ここで action を列挙する ===
                let possible_actions: Vec<BeamSearchAction> = Vec::new();
                // 例：possible_actions.extend(enumerate_actions(now_state, gc));

                for action in &possible_actions {
                    // --- Promising prune（差分評価が可能なときだけ有効）---
                    // let v = /* now_state の累積 beam_value */ + self.evaluate_diff(now_state, action, gc);
                    // let r: f64 = gc.rng.random();
                    // if !queues[d + 1].promising(v + r) {
                    //     continue;
                    // }

                    // scratch を now_state に戻して action を試す（アロケーションなし）
                    // apply_action が scratch.hash を差分更新することを想定
                    scratch.load(now_state);
                    scratch.apply_action(action);

                    let beam_value = self.evaluate(&scratch, gc);
                    let r: f64 = gc.rng.random();

                    let item = Item {
                        prev_depth: d,
                        prev_index: i,
                        prev_action: Some(action.clone()),
                        beam_value,
                        rand_value: beam_value + r,
                        hash: scratch.hash,
                    };

                    queues[d + 1].push(item);
                }
            }

            // 次の深さに進む。curr_states を prev_states に渡し、前 prev は破棄
            prev_states = curr_states;
        }

        // 経路復元：候補が尽きた深さは empty になりうるので、非空の最深部まで巻き戻してから辿る
        let mut d = self.depth;
        while d > 0 && effective_items[d].is_empty() {
            d -= 1;
        }
        let mut actions: Vec<BeamSearchAction> = Vec::with_capacity(d);
        let mut index = 0usize;
        while d > 0 {
            let item = &effective_items[d][index];
            if let Some(a) = &item.prev_action {
                actions.push(a.clone());
            }
            let nd = item.prev_depth;
            let ni = item.prev_index;
            d = nd;
            index = ni;
        }
        actions.reverse();
        actions
    }
}

// ---- エントリポイント（実運用時は自分の main に置き換える）---------------

fn main() {
    let mut gc = GameConst::new(42);
    let mut bs = BeamSearch::new();
    bs.init(/* width = */ 1000, /* depth = */ 50);
    // BeamSearchState::apply_action が Zobrist hash を差分更新していて、かつ
    // 初期状態の hash も正しくセット済みなら、これを true にすると dedup が走る。
    // bs.dedup_enabled = true;

    let state = BeamSearchState::new();
    let actions = bs.run(&state, &mut gc);
    eprintln!("obtained {} actions", actions.len());
    // for a in &actions { /* 出力 or 適用 */ }
}
