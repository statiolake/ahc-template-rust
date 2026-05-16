---
name: fast-beam-search
description: Use when writing a high-throughput beam search for heuristic contests (AHC / マラソン / competitive programming). Covers the lazy-sort queue with 2×width buffer, border-based O(1) rejection, incremental diff evaluation + promising prune, scratch-state reuse (Load vs Copy), random tie-break, backpointer path reconstruction, rolling state storage, and Zobrist-hash dedup with epoch-based open-addressing hash set. Rust reference implementation is in reference.rs.
---

# fast-beam-search

ヒューリスティック系の beam search を定数倍まで詰める際の設計テクニック集。`reference.rs` に Rust の骨組みが入っているので、状態とアクションだけ埋めれば動く。

## いつ使うか

- AHC など探索幅 W と深さ D の beam search で、W·D·(アクション列挙数) が数百万〜数千万スケールになり定数倍が効いてくるとき
- 1 回の探索で根から最深部までのアクション列をまとめて決定したいとき（本テンプレは `run()` が `Vec<BeamSearchAction>` を一括返却する設計）

逆にグリッド幅が小さく 1 ターンあたり数千ノードしか見ない問題なら、このテンプレは過剰。普通の `BinaryHeap` + `clone()` で十分。

## 核となる 10 のテクニック

### 1. 2×width ラッシュバッファ方式の PriorityQueue

`BinaryHeap` は要素ごとに O(log N) 払う。上位 W 個だけ欲しいとき、次のほうが速い：

- 容量 `2·W` の `Vec<Item>` を用意
- push は末尾に書くだけ（比較なし、O(1)）
- 容量が埋まった瞬間だけ一括 `sort_unstable_by` して先頭 W 個に切り詰め
- 最後に `Sort(true)` を一度呼んで順序を確定させて pop

**なぜ速い**：push が平均 O(1)。sort 回数は 高々 `⌈N / W⌉` 回で、1 回あたり O(2W log 2W)。N が 2W を大幅には超えない（border 棄却が効く）ため、実質的に push あたり分配コストが O(log W) 程度で収まる。かつキャッシュ局所性が heap より圧倒的によい。

### 2. Border による O(1) 棄却

sort+切り詰めのたびに `border = items[W-1].value` を記録する。以降の push は「値 < border なら即 return」で済む。

```
if self.border > item.rand_value { return false; }  // コピーすら発生しない
```

**なぜ効く**：評価値が途中から安定してくると、新しい候補のほとんどは下位に入って切り捨てられる運命。border 比較は単なる float 比較 1 回。`Item` のフィールド書き込みすら回避できる。

### 3. Promising チェックで ApplyAction 自体を省く

さらに強いのは、`Push` より前に「この手は有望か？」を判定してしまうこと：

```rust
let v = now_state.beam_value + self.evaluate_diff(now_state, action, gc);
// 差分評価をするときの乱数値は今後のアイテムでも再利用したいので、先に計算して使い続ける
let r = rng.random::<f64>();
if !queues[d+1].promising(v + r) { continue; }
scratch.load(now_state);          // ← 棄却されるならここも踏まない
scratch.apply_action(action);     // ← ここも
self.evaluate(&scratch, gc);      // ← ここも
```

**前提**：`evaluate_diff(state, action)` が `apply_action` より十分安い（差分計算できる）。これが可能な問題では桁違いに効く。

### 4. スクラッチ state + `load()` vs `clone()`

深さ `d` でのアクション試行ループで **1 個の可変 state `scratch` を使い回す**。各試行で：

```rust
scratch.load(now_state);        // アロケーションなしで上書き
scratch.apply_action(action);   // 試す
// 評価して push
// 次のループで scratch はまた load() される
```

**生存した候補だけ** 次の深さで clone される（`queues[d].pop()` 後の展開フェーズ）。試行中は一度もアロケーションが起きない設計。

**重要**：`load()` は **フィールドを書き換えるだけで Vec の realloc を起こさない** ように書く。Vec フィールドがあるなら `other_vec.clone_from(&other.vec)` を使って容量を再利用する（`= other.vec.clone()` だと毎回 realloc）。

### 5. ランダムタイブレーク

評価値が同値になる候補が多いと、beam の多様性が潰れて全部同じ方向に縮退する。小さい乱数を上乗せした `rand_value` でソートしてばらけさせる：

```rust
item.beam_value = self.evaluate(&scratch, gc);   // 本物の評価値
item.rand_value = item.beam_value + rng.random::<f64>();  // 選抜用
```

pop 後の展開では元の `beam_value` を使い、border/sort では `rand_value` を使う。

### 6. バックポインタによる経路復元 + 一括返却

各 `Item` に `(prev_depth, prev_index, prev_action)` を持たせるだけ。state の系列を保存する必要がない。

最終的に最良のリーフ（`effective_items[depth][0]`）から親を辿って `prev_action` をスタックに積み、最後に reverse して返す。これで **根から末端までのアクション列 `Vec<BeamSearchAction>` が 1 回の `run()` で得られる**。

ターンをまたいで同じ探索結果を使い回したいなら呼び出し側でそのまま配列を消費する。内部に `calculated` / `now_depth` といった状態を持たせないほうがコードがシンプルで速い（不要な bookkeeping と state コピーが減る）。

### 7. state は 2 深さ分だけ rolling 保持

survivors の **state** を全深さぶん貯める必要はない。必要なのは「今いる深さ d」と「1 個前 d-1」の 2 枚だけ。

- `prev_states`：直前の深さの state 群
- `curr_states`：現在の深さ（queue から pop して親から clone + apply したもの）
- d→d+1 に進むタイミングで `prev_states = curr_states`、それ以前の state は破棄

**なぜ効く**：メモリ使用量が O(W · D) → O(W) に落ちる。AHC で W=3000, D=1000, state が数 KB なら数 GB → 数 MB。キャッシュ局所性も改善。経路復元に必要な `effective_items` は深さ分（軽量な backpointer だけ）残すが、こちらは 1 要素あたり数十バイトなので問題にならない。

### 8. 深さごとに独立な Queue

`queues: Vec<BeamSearchQueue> = (0..=depth)` と持っておくと、各深さで `Init()` → push → sort/pop の流れが素直になる。push は `queues[d+1]` へ、pop は `queues[d]` から。

### 9. プリアロケーション

- `Vec::with_capacity(width)` で survivors 配列
- queue バッファは固定 `2·W`
- scratch も 1 個使い回し

動的に伸ばさないのがポイント。realloc が起きないので測定が安定する。

### 10. Zobrist hash + epoch 付き open-addressing hash set で同一状態を除去

異なるアクション列で同じ盤面に到達することが多いと、beam が実質的に同じ状態で埋まって幅が潰れる。ハッシュで dedup して候補の多様性を維持する。

**2 つの要素技術の組み合わせ**：

1. **Zobrist hash**：盤面の各「要素」（cell の値 / 駒の位置 / フラグ / etc.）ごとに 64bit のランダム値を事前計算し、状態のハッシュをそれらの XOR で定義する。状態の一部が変わったら「古い値を XOR-out、新しい値を XOR-in」で **ハッシュを差分更新** できる（full rehash 不要）。apply_action 内で更新するのがポイント。

2. **epoch 付き open-addressing hash set**：dedup 用の hash set を `HashSet::clear()` するのは要素数ぶん O(N)。代わりに「エントリの `stamp` が現在の `epoch` と一致しているときだけ有効」とすると、`clear` は **epoch を +1 するだけで O(1)**。深さごとにクリアしたいユースケースに刺さる。

**どこに差し込むか**：`queues[d]` の **pop フェーズ**（`sort(true)` 後）に入れる。push 時ではない。

**push 時ではなく pop 時にする理由**：push 時 dedup だと「最初に見た候補が残る」＝スコア順ではない。pop 時なら sort 後なので **同じ hash の中で最もスコアが高いものが採用される**。これが正しいセマンティクス。

**副作用**：重複ぶんだけ survivors 数が width を下回る。実効ビーム幅が落ちることになる。対策は単純で、**重複率ぶん `default_width` を増やしておけばよい**。lossy dedup で枝を潰すぶん、広い幅で補えば期待通りの多様性が得られる。

**lossy dedup という選択肢**：

hash に含めるフィールドを **意図的に削る** と、厳密には違うが本質的に同じ状態を同一視できる。例：`(head, tail, progress, remaining_mask)` だけ hash に入れる → 中盤の経路違いを全部 1 本にまとめる。AHC ではこの lossy 戦略が exact dedup より強いことがよくある。最適解を取り逃がすリスクはあるが、beam 幅を倍増させる価値は高い。

**注意点**：

- **hash は必ず incremental 更新**。apply_action の中で「old 値を XOR-out してから新値を XOR-in」。忘れると dedup が事実上無効になる。
- **hash table サイズは 2 のべき乗**。`idx = h as usize & (len - 1)` で高速マスク演算できる。`%` は遅い。
- **epoch の wrap は気にしなくてよい**。`run()` 1 回の中で epoch がインクリメントされるのは高々「深さ D 回」。u32 の範囲を超えることは現実的にない。
- **Zobrist の乱数テーブルは固定 seed**。再現性とデバッグ性のため。

構造体の実装・pop フェーズへの差し込み方・apply_action での XOR 更新のパターンはすべて `reference.rs` にコメント付きで載せている。

## 実装時チェックリスト

新しく書くとき、以下を順に確認：

- [ ] `BeamSearchState` に `load(&mut self, other: &Self)` を実装し、**Vec 等は `clone_from` で容量再利用**
- [ ] `apply_action` は **in-place**（`&mut self`）である
- [ ] 評価関数が `O(状態サイズ)` でないなら `evaluate_diff` を用意
- [ ] `Item` のサイズを小さく保つ（大きい action は `Rc<>` か index 化）
- [ ] `sort_unstable_by` + `total_cmp` or `partial_cmp` を使う（`sort_by` より速い）
- [ ] float 比較で NaN を出さない設計（出るなら `total_cmp`）
- [ ] 乱数は `rand_pcg::Pcg64Mcg` か `rand_xoshiro::Xoshiro256PlusPlus`（`thread_rng` は遅い）
- [ ] release プロファイルで `debug = true`（本リポジトリの `Cargo.toml` は設定済み）
- [ ] `#[inline]` を hot path（`push`, `promising`, `len`）に付与検討
- [ ] 探索の序盤で `num_effective_states[d] == 0` になったら `depth` を縮める退避処理
- [ ] 状態に `hash: u64` フィールドを持たせ、`apply_action` 内で Zobrist 差分更新
- [ ] `queues[d]` の **pop フェーズ**（`sort(true)` 後）で `TurnDedup` に `insert`、深さの頭で `clear`
- [ ] Zobrist 乱数テーブルは固定 seed（再現性確保）

## よくある落とし穴

1. **`clone_from` の代わりに `= other.clone()`**：Vec の realloc が発生する。計測すると体感で 10-30% 遅くなる。
2. **`sort_by` を毎 push ごとに呼ぶ**：これだと 2×W バッファの意味がなくなる。バッファが埋まったときだけ呼ぶ。
3. **border を `push` 成功時に更新**：border は **sort 直後にしか更新しない**。成功 push で動かすと不安定になる。
4. **NaN が入る評価関数**：ソートが壊れて順位がぐちゃぐちゃになる。`f64::total_cmp` を使うか、評価関数側で ±INF に clamp する。
5. **同じ `scratch` を `load()` せずに `apply_action` し続ける**：前の試行の変更が残る。必ず `load()` で初期化。
6. **全深さの state を貯め込む**：rolling 2 depths で十分。`Vec<Vec<State>>` 全保持だとメモリが O(W·D) で破裂する。経路復元に必要なのは `effective_items` だけ。
7. **Zobrist hash を apply_action 外で計算する**：hot path で full rehash になってしまう。必ず「変化したぶんだけ XOR」を apply_action 内部に織り込む。
8. **dedup hash set を `HashSet::clear()` で消す**：深さごとに O(N) 払う羽目になる。epoch カウンタ方式に置き換える。

## 参考実装

`reference.rs` に Rust テンプレートを置いている。`BeamSearchState` / `BeamSearchAction` の中身と `possible_actions` 列挙だけ問題固有に埋めれば動く。`src/main.rs` に貼り付けて使う想定。

**API**：

```rust
let mut gc = GameConst::new(seed);
let mut bs = BeamSearch::new();
bs.init(width, depth);
// Zobrist hash を apply_action で差分更新してるなら
// bs.dedup_enabled = true;
let actions: Vec<BeamSearchAction> = bs.run(&initial_state, &mut gc);
```

`run()` は根から末端までの全アクション列を一括で返す。内部に `calculated` / `now_depth` といったターン跨ぎの状態は持たない（シンプルで速い）。
