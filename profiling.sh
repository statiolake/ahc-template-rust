#!/bin/sh
set -xe

cargo build --release
perf record --call-graph dwarf ./target/release/ahc058 < tools/in/0000.txt > /dev/null

# スクリプト生成は時間がかかるのでコメントアウト。Firefox Profiler とかで見た
# い場合はスクリプトが必要だけど、hotspot で見る場合は不要だし。
#/usr/lib/linux-tools/5.15.0-122-generic/perf script > perf.script
