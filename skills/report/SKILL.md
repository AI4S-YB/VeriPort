---
name: report
description: Generate and interpret the acceptance report of a veriport project, saying which items are bugs, which are acceptable differences, which need optimization, and which features are not yet covered. Use when the user asks "how is it going", "can it be released" or "what problems remain".
---

# Acceptance report

1. Run `veriport report`, then read `validation/REPORT.md`.
2. Explain to the user in the order below, using only the raw numbers from the report:
   - The verdict, and every item under "未达标的原因" (reasons the contract is not met).
   - Untriaged differences: how many there are, and which stage each one is stuck at. If this is not zero, the software cannot be released.
   - Unresolved bugs: from highest to lowest severity, stating how many records are affected and whether downstream results change.
   - Optimizations: run time and memory as multiples of the reference software.
   - Uncovered features and features the contract explicitly excludes.
   - Acceptable differences and reference defects: how many of each, and on what grounds.
3. When `decisions/queue.md` has pending decisions, list them one by one and explain the consequences of each option.

For findings the report marks "记录不合规" (record not compliant), say what is missing (usually a difference classified as acceptable without evidence); do not supply the justification for it.

Whether to release is the user's decision. Even when the verdict is "满足契约" (meets the contract), say only "meets the contract, pending review"; do not say "ready for release".
