# oracle

Real output of the reference software. May only be produced by `veriport capture` and must not be written with editing tools:

```
veriport capture --input tests/fixtures/dev-small --out tests/oracle/dev-small -- <reference software command> {input} {out}
```

Each capture generates a new directory containing the output files and `RUN.json` (full command, capture time, time taken and peak memory).
If dump statements have been added to the reference software, it can write the record counts of each stage, in the `veriport-trace` format, to the file that the environment variable `VERIPORT_TRACE`
points to, and it is saved as `stages.json` in the same directory. After capturing, run `veriport seal` to seal.

`capture` also saves the reference software's standard output, standard error and exit code as `stdout.txt`, `stderr.txt` and
`exit_code.txt` in the same directory. When the reference software is supposed to exit with an error on some input, add `--expect-exit <exit-code>`; when the exit code does not match, no result is saved.
`{input}` and `{out}` are replaced with quoted absolute paths. When the reference software itself cannot handle paths with spaces,
`cd` first in the command and then use relative paths.
