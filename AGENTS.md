# ztk-cli

Rust 命令行工具:在 pi、omp、Claude Code、opencode 2、WorkBuddy CLI、Trae 里裁剪工具输出。用法见 `README.md`。

## 命令

```sh
cargo fmt --check
cargo clippy --all-targets
cargo nextest run
```

## 发布

改 `Cargo.toml` 的 `version` 并提交,推送同名标签 `v<version>`。`.github/workflows/release.yml` 在每次推送时跑三平台测试、构建和安装脚本实测,标签全部通过后才发布。

## 约束

- 平台差异集中在 `src/platform.rs`。Windows 上比较路径前先用 `slashes` 统一成 `/`,否则 `deny` 会漏掉 `C:\app\.env`。
- `src/shape/` 移植自 omp 19.8.14(MIT,`LICENSE-omp`),行为由 `tests/parity` 逐项对照。`src/shape/one_run.rs` 不来自 omp。
- `pin_top`(默认 2)是与 omp 选行规则唯一的有意差异:omp 按“名次 ÷ 行长^¼”选行,输出上千行时,得分第一的长行会被较短的次要行挤掉。100 次裁剪实测,强制保留前 0、1、2、3 行时,关键行可见率为 66%、70%、77%、77%,token 不增加。对照测试固定用 0。
- 凭据不得放进 `~/.ztk`:模型会顺着 `[cut: 路径]` 浏览上级目录。

## 宿主的实际行为

文档没写或写错,只能实测;升级宿主后要重测。实测版本:pi 1.11.0、omp 19.8.6、WorkBuddy CLI 2.191.9、Claude Code 2.1.358、opencode 2.6.7、Trae 国内版 3.4.45(只在 Linux 上测过)。

- Claude Code 的替换结果必须与原结果同结构,否则被忽略;失败命令的输出无法替换;超长输出要删掉 `persistedOutputPath`,否则又变成预览。
- Windows 上 Claude Code 用 Git Bash 跑 hook,没装时用 PowerShell:反斜杠会被 Git Bash 吃掉,带引号的路径 PowerShell 只打印不执行。权限规则里的路径要写成 `//c/Users/…`。
- Claude Code 自己给 `Read` 编号,省略中间行会让行号错位,只能给连续一段。附注(`additionalContext`)以系统提醒的身份送达,只写行号,不放文件内容;上限 10,000 字符。hook 运行时 transcript 常常还没有当前调用。
- WorkBuddy 同时发 `call_id` 和 `tool_use_id`,Claude Code 只发后者;共享的 `Input` 不能把两者设成别名,否则解析失败。
- WorkBuddy 文档写的 `modifiedInput` 无效,实际字段是 `updatedInput`;失败的 Bash 走 `PostToolUse`,可直接替换。
- WorkBuddy 默认禁止读取项目外文件,安装时必须加一条只覆盖存档目录的 Read 权限。
- omp 默认开启 `compaction.supersedeReads`,会清空同一路径的旧读取结果,所以 omp 上重复读取不能折叠成 `↺`。
- Trae 忽略 `updatedToolOutput`,只认 `PreToolUse` 的 `updatedInput`(整体替换参数),所以改写命令,把输出接到 `ztk pipe trae`。原命令必须保持明文:Trae 靠它识别 `rm -rf` 并弹出确认。
- Trae 的 hook 默认关闭,要用户在设置里打开;hook 输入没有 transcript,只有 `UserPromptSubmit` 带 `prompt`。
- Trae 的命令在沙箱里运行,写 `~/.ztk` 要在 `~/.trae-cn/permission/global.json` 的 `resourceAuthorization.filesystem.readWrite` 里放行。
- Trae 每次调用都新开 shell(实测 zsh),`cd`、`export` 不保留。前台命令默认 120 秒后转后台,只给出已有输出,所以管道到时限的 5/6 就改为原样透传。
- Trae 的模型看得到改写后的命令,会照着写出多层包装,所以改写前先用 `unpiped` 拆掉。
- Trae 3.4.45 在 Linux 上会把失败命令的退出码随机报成 0,不装 ztk 也一样(10 次里 4 次)。
