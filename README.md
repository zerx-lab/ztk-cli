<div align="center">

# ztk

**把编程 agent 的工具输出，裁到只剩需要的行**

pi · omp · Claude Code · opencode 2 · WorkBuddy CLI · Trae

</div>

---

更少的 token，同样的信息。原文存在本机，agent 可以随时读回。

## 快速开始

**1. 安装**

macOS / Linux：

```sh
curl -fsSL https://github.com/zerx-lab/ztk-cli/releases/latest/download/install.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://github.com/zerx-lab/ztk-cli/releases/latest/download/install.ps1 | iex
```

**2. 登录并接入**

```sh
ztk login      # 登录蔷薇云
ztk install    # 接入本机已有的 agent
ztk doctor     # 检查
```

重启 agent 后生效。

**Trae**：还需要在 Trae 里打开 **设置 > Hooks > 已配置的 Hooks**。Trae 不允许替换工具结果，所以只裁剪终端命令的输出，这些命令会显示成 `{ … } 2>&1 | ztk pipe trae …`。支持国内版的 macOS 和 Linux，暂不支持 Windows。

**升级**：重新运行安装命令，再运行一次 `ztk install`。

<details>
<summary>其他安装方式</summary>

- 换安装目录：先设置环境变量 `ZTK_INSTALL_DIR`。默认是 `~/.local/bin`，Windows 是 `%LOCALAPPDATA%\Programs\ztk`。
- 安装指定版本或使用镜像：先设置 `ZTK_RELEASE_URL`，例如 `https://github.com/zerx-lab/ztk-cli/releases/download/v0.1.0`。
- 从源码安装：`cargo install --locked --git https://github.com/zerx-lab/ztk-cli`

</details>

## 卸载

先从各 agent 中移除 ztk，再删除程序。

macOS / Linux：

```sh
curl -fsSL https://github.com/zerx-lab/ztk-cli/releases/latest/download/uninstall.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://github.com/zerx-lab/ztk-cli/releases/latest/download/uninstall.ps1 | iex
```

记录（`~/.ztk`）和配置（`~/.config/ztk`，含登录密钥）会保留，不需要时请手动删除。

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
| `ztk install claude` | 只接入指定的 agent：`pi`、`omp`、`claude`、`opencode`、`codebuddy`、`trae` |
| `ztk config` | 查看当前配置和配置文件位置 |
| `ztk prune` | 清理旧记录 |
| `ztk uninstall` | 只从 agent 中移除，保留程序 |

## 隐私

工具输出、命令和当前请求会发送到你配置的服务。常见格式的密钥会先遮盖，但不保证全部识别；敏感路径请写进配置文件的 `deny`。

## 许可

[MIT](LICENSE)。部分代码移植自 omp，见 [LICENSE-omp](LICENSE-omp)。
