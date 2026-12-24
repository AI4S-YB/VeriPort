# decisions

设计决策记录，一事一文件，文件名 `NNNN-简短标题.md`，写明背景、选择和原因。

`queue.md` 是待研究者裁决的事项，只追加。研究者选了哪个选项，由他们本人运行 `veriport decide Q<编号> --decision <选项> --by 姓名` 记录；
在那之前报告把它算作“待裁决”。Agent 可以按默认选项先往下做，但不能替研究者记下决定，也不要在记录里写“研究者已裁决”。

`reference/` 是参考软件自身的问题：被照原样复现的疑似 bug、写死的假设、与文档不符的行为。用 `veriport issue new` 新建，
写明现象、证据和影响。它们不是移植的错误，但会原样进入最终报告。

`advice/` 是复现之后的建议：与参考软件一致之后，哪里值得做得更好。用 `veriport advice new` 新建，一条一个文件。
每条都要写依据，并如实标明做了之后输出是否还与参考软件一致（`changes_results`）。

`rulings.json` 是研究者的决定，只能由研究者本人在终端运行 `veriport decide` 写入，Agent 不能运行这条命令，也不能编辑这个文件：

- 问题（R 编号）：`keep`（保持与参考软件一致）、`fix`（改正，偏离参考软件）、`upstream`（保持一致并报告给上游）。
- 建议（A 编号）：`accept`、`decline`。
- 发现（F 编号）：`acceptable`、`reference-defect`、`bug`。一条差异算不算“可接受”或“参考实现的缺陷”，只看这里；`bug` 表示研究者认定它是 bug，文件里写的类别不算。
- 待裁决事项（Q 编号）：选的选项，原样记下。

写在问题、建议、发现文件里的决定和 `decided_by` 都不算数。命令里也不能读写 `rulings.json`：谁决定了什么，看 `veriport finding list`、`veriport issue list`、`veriport advice list` 和报告。
