# holdout

留出数据及其参考输出，用来度量开发过程中没见过的数据上的一致率。

使用独立评估环境时（见 `veriport/evaluator.yaml`），留出数据不放在这里，而是由研究者直接放到评估方的
`holdout/` 目录，并在那里用 `veriport capture` 采集参考结果。开发机上的这个目录保持为空。
提交评估时不会带上这个目录，评估方也拒绝接收提交方送来的留出数据。

实现 Agent 和性能 Agent 不可读取本目录。留出数据上的失败只回传数量和首个分歧阶段，不回传内容。

约定的布局（评估方的目录里）：

```
holdout/<数据名>/…            输入。目录里的所有文件都会复制给被评估的程序，只放输入本身
holdout/oracle/<用例>/…       参考结果，由 veriport capture 产生
holdout/PROVENANCE.md         数据的来历和生成参数
```

验证 Agent 在 `validation/holdout-request.md` 里写明每份数据的要求和采集命令；用例里的路径必须与之完全一致。
