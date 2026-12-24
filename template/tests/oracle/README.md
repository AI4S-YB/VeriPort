# oracle

参考软件的真实输出。只能由 `veriport capture` 产生，不得用编辑工具写入：

```
veriport capture --input tests/fixtures/dev-small --out tests/oracle/dev-small -- <参考软件的命令> {input} {out}
```

每次采集生成一个新目录，包含输出文件和 `RUN.json`（完整命令、采集时间、用时和峰值内存）。
参考软件如果加了转储语句，可以把各阶段的记录数按 `veriport-trace` 的格式写到环境变量 `VERIPORT_TRACE`
指向的文件，它会保存为同一目录下的 `stages.json`。采集后运行 `veriport seal` 封存。

`capture` 还会把参考软件的标准输出、标准错误和退出码存为同一目录下的 `stdout.txt`、`stderr.txt`、
`exit_code.txt`。参考软件在某份输入上本来就该报错退出时，加 `--expect-exit <退出码>`；退出码不符时不保存任何结果。
`{input}` 和 `{out}` 会替换成加了引号的绝对路径。参考软件自己处理不了带空格的路径时，
在命令里先 `cd` 再用相对路径。
