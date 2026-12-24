# validation

- `attestations/`：评估证明。每次 `veriport eval`（本地，未签名）或 `veriport submit`（独立评估，带签名）生成一份。
  报告里的一致率、用时、内存只取自这里，并且只取针对当前代码的那一份。任何人不得手工编辑：
  签名对不上的证明会被整份丢弃，并在报告里列为阻碍项。
- `findings/`：每个差异一份记录。评估器会为每一项未通过的检查自动建一条“未分类”；其他来源的用 `veriport finding new` 创建。
- `metrics.json`：只剩 `options_supported`（已支持的参数个数）一项。其余度量不从这里读。
- `REPORT.md`：由 `veriport report` 生成，不要手工编辑。
