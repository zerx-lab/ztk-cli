<div align="center">

# ztk

**把编程 agent 的工具输出，裁到只剩需要的行**

pi · omp · Claude Code · opencode 2 · WorkBuddy CLI

</div>

---

更少的 token，同样的信息。原文存在本机，agent 可以随时读回。

## 快速开始

需要 Rust 工具链，支持 macOS 和 Linux。

```sh
# 1. 安装
cargo install --locked --git https://github.com/zerx-lab/ztk-cli

# 2. 登录蔷薇云
ztk login

# 3. 接入本机已有的 agent
ztk install

# 4. 检查
ztk doctor
```

重启 agent 后生效。升级 ztk 后，再运行一次 `ztk install`。

## 登录

`ztk login` 会提示输入[蔷薇云](https://qwld.cn)的邮箱和密码，并自动创建密钥、写入配置。密码不会保存。

使用自己的评分服务：

```sh
printf %s "$TOKEN" | ztk config --url https://你的服务地址 --token-stdin
```

未登录或服务不可用时，ztk 只按首尾位置裁剪，不会中断 agent。

## 常用命令

| 命令 | 作用 |
|---|---|
| `ztk` | 打开终端界面，查看实时调用和统计 |
| `ztk stats` | 查看节省的 token |
| `ztk show 12` | 查看第 12 次调用被隐藏的行 |
| `ztk install claude` | 只接入指定的 agent：`pi`、`omp`、`claude`、`opencode`、`codebuddy` |
| `ztk config` | 查看当前配置和配置文件位置 |
| `ztk prune` | 清理旧记录 |
| `ztk uninstall` | 从 agent 中移除 |

## 隐私

工具输出、命令和当前请求会发送到你配置的服务。常见格式的密钥会先遮盖，但不保证全部识别；敏感路径请写进配置文件的 `deny`。

## 许可

[MIT](LICENSE)。部分代码移植自 omp，见 [LICENSE-omp](LICENSE-omp)。
