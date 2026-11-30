#!/bin/sh
# Fills each fuzz target's corpus folder: the synthetic fixtures for the binary formats, the
# text and file seeds in `seeds/`, and every input in `regressions/` that once crashed a target.
set -eu
cd "$(dirname "$0")"
src=../tests/fixtures/synthetic
seed() {
    target=$1
    shift
    mkdir -p "corpus/$target"
    for f in "$@"; do
        cp "$src/$f" "corpus/$target/"
    done
}
seed archive synthetic.bcsar
seed sequence short.bcseq
seed bank sine.bcbnk
seed wave sine.bcwar sine_dsp.bcwav sine_pcm16.bcwav
seed stream sine.bcstm
seed wave_sound sine.bcwsd
seed group banks.bcgrp
for dir in seeds/* regressions/*; do
    [ -d "$dir" ] || continue
    target=$(basename "$dir")
    mkdir -p "corpus/$target"
    find "$dir" -type f ! -name .gitkeep -exec cp {} "corpus/$target/" \;
done
