---
name: report
description: Generate and interpret the acceptance report of a veriport project, saying which items are bugs, which are acceptable differences, which need optimization, and which features are not yet covered. Use when the user asks "how is it going", "can it be released" or "what problems remain".
---

# Acceptance report

1. Run `veriport report`, then read `validation/REPORT.md`.
   The file is written in the project's report language, so it may be in Chinese while everything the commands print is English. The section names quoted below are the English ones; a Chinese report has the same sections in the same order. For the verdict and the reasons it is not met, go by what `veriport report` and `veriport status` print.
2. Explain to the user in the order below, using only the raw numbers from the report:
   - The verdict, and every item under "Reasons the contract is not met".
   - Untriaged differences: how many there are, and which stage each one is stuck at. If this is not zero, the software cannot be released.
   - Unresolved bugs: from highest to lowest severity, stating how many records are affected and whether downstream results change.
   - Optimizations: run time and memory as multiples of the reference software.
   - Uncovered features and features the contract explicitly excludes.
   - Acceptable differences and reference defects: how many of each, and on what grounds.
3. When `decisions/queue.md` has pending decisions, list them one by one and explain the consequences of each option.

For findings the report marks "record not compliant", say what is missing (usually a difference classified as acceptable without evidence); do not supply the justification for it.

Whether to release is the user's decision. Even when the verdict is "meets the contract, pending researcher review", say only "meets the contract, pending review"; do not say "ready for release".
