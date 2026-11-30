# Regression inputs

Every input that has crashed a fuzz target is kept here, in the folder named after the target,
even after the bug is fixed. `seed.sh` copies them into the corpus, and CI replays each one on
every pull request.

To add one: copy the file from `fuzz/artifacts/<target>/` into `fuzz/regressions/<target>/`,
named after what it caught, then fix the bug.
