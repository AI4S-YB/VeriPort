# holdout

Holdout data and its reference output, used to measure concordance on data not seen during development.

When an independent evaluation environment is used (see `veriport/evaluator.yaml`), the holdout data is not kept here; the researcher puts it directly into the evaluator's
`holdout/` directory and collects the reference results there with `veriport capture`. This directory on the development machine stays empty.
A submission for evaluation does not carry this directory along, and the evaluator also refuses to accept holdout data sent by the submitting side.

The implementer and the perf agent may not read this directory. For failures on holdout data only the count and the first diverging stage are sent back, not the content.

The agreed layout (in the evaluator's directory):

```
holdout/<dataset>/…           inputs. All files in the directory are copied to the program under evaluation; put only the inputs themselves here
holdout/oracle/<case>/…       reference results, produced by veriport capture
holdout/PROVENANCE.md         where the data comes from and the generation parameters
```

The validator states the requirements and the capture command for each dataset in `validation/holdout-request.md`; the paths in the cases must match it exactly.
