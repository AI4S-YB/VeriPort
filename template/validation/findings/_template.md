---
id: F0000
title: ""
# bug | acceptable | reference-defect | optimization | uncovered | untriaged
class: untriaged
# open | fixed | accepted
status: open
# critical | major | minor | unknown —— 按科学影响排，不按数量排
severity: unknown
milestone: ""
# 定位到的处理阶段
stage: ""
# 受影响的记录数 / 参与比对的记录总数
affected: 0
total: 0
# yes | no | unknown —— 是否改变下游结果（基因计数、变异位点等）
downstream: unknown
dataset: ""
# 最小复现输入的路径，位于 tests/regression/
repro: ""
# acceptable 和 reference-defect 算不算数，只看研究者本人运行 veriport decide <编号> 记下的决定；
# 在那之前按未分类计。这一栏只有一种情况要填：
#   auto —— 参考软件自身两次运行不一致（只适用于 acceptable），evidence 指向 tests/oracle/ 下两次运行的输出
# 填别的（包括研究者的姓名）报告都不认。
decided_by: ""
evidence: ""
# 评估器自动建立的记录会填这一项，指向对应的检查；手工建立的留空
source: ""
---

## 现象

## 期望（参考软件输出）

## 实际（Rust 输出）

## 原因

## 处理
