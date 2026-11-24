#!/bin/sh
# Copies the synthetic fixtures into each fuzz target's corpus folder.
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
