# skills/ — WorkDive 能力包目录

每个技能一个目录：`skills/<name>/SKILL.md`（可附带脚本与资源）。这是**内置技能**，随版本发布；
用户下载或自建的技能放在 `~/.workdive/skills/<name>/SKILL.md`，运行时与内置技能合并加载，同名时用户目录优先。

## SKILL.md 的格式

```markdown
---
name: calculator-input
description: 打开计算器并一次性输入算式（例如 "123+456"），适用于需要算术结果而不想手动点击键盘的场景。
---

# 计算器输入

## 触发
用户说「用计算器算 123+456」「打开计算器输入 123+456」。

## 步骤
1. 打开计算器（launch_app / 搜索）。
2. 用一次 `text` 输入整串 `123+456=`，不要逐字符输入。
3. 读取结果并回报。
```

- `name`：小写字母、数字、连字符；与目录名一致。
- `description`：**触发条件**，写成一句话，说明「什么时候用这个技能」；运行时用来匹配用户意图。
- 正文：**执行步骤**，写清楚每一步做什么、失败时怎么办；不写角色设定（那是 `PROMPT.md`），
  不写总守则（那是 `AGENTS.md`）。

## 加载与合并

- 内置：`skills/<name>/SKILL.md`（本目录），随仓库发布。
- 下载 / 自建：`~/.workdive/skills/<name>/SKILL.md`，同名时优先于内置。
- 索引：`skills/manifest.json` 记录每个技能的 `name`、`description`、`source`、`enabled`；
  合并时以磁盘上的 `SKILL.md` 为准，`manifest.json` 只作说明与开关。
- 运行时只在**命中触发条件**时把正文注入上下文，不把所有技能全文塞给模型。
