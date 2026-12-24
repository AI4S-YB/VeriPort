# regression

The minimal reproducing input of each finding, with the directory name matching the finding id. Kept after the fix, as a regression test.

`xc-<probe>-<n>/` is saved automatically by `veriport crosscheck`: `input/` is the reduced input, `expected/` is the output of the reference software
(or of the shadow implementation), and `actual/` is the output of the implementation. The corresponding finding points here in its `repro` field.
