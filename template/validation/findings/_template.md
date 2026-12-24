---
id: F0000
title: ""
# bug | acceptable | reference-defect | optimization | uncovered | untriaged
class: untriaged
# open | fixed | accepted
status: open
# critical | major | minor | unknown — ranked by scientific impact, not by count
severity: unknown
milestone: ""
# the processing stage it was located in
stage: ""
# number of affected records / total number of records compared
affected: 0
total: 0
# yes | no | unknown — whether downstream results change (gene counts, variant sites, etc.)
downstream: unknown
dataset: ""
# path of the minimal reproducing input, located in tests/regression/
repro: ""
# Whether acceptable and reference-defect count depends only on the decision the researcher recorded in person by running veriport decide <id>;
# until then the finding counts as untriaged. This field is to be filled in in only one case:
#   auto — two runs of the reference software itself disagree (applies only to acceptable); evidence points to the outputs of the two runs under tests/oracle/
# Anything else filled in (including the researcher's name) is not recognized by the report.
decided_by: ""
evidence: ""
# filled in for records the evaluator creates automatically, pointing to the corresponding check; left empty for records created by hand
source: ""
---

## Symptom

## Expected (reference software output)

## Actual (Rust output)

## Cause

## Resolution
