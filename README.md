# ztk-cli

把编程 agent 的工具输出裁到当前调用需要的行。支持 pi、omp、Claude Code、opencode 2 和 WorkBuddy CLI(CodeBuddy Code)。

行由评分服务排序(蔷薇云的 Rosehip,或你自己的服务),裁剪在本机完成,规则移植自 omp 19.8.14 的 Spotlight。原文存在本机,agent 可以随时读回。

## 安装

需要 Rust 工具链;依赖 Unix 接口,不支持 Windows。

```sh
cargo install --locked --git https://github.com/zerx-lab/ztk-cli
ztk login            # 登录蔷薇云(https://qwld.cn),自动开通并创建密钥
# 或直连自己的服务:
# printf %s "$TOKEN" | ztk config --url https://你的服务地址 --token-stdin
ztk install          # 找到的宿主全部安装;也可指定 pi、omp、claude、opencode、codebuddy
ztk doctor           # 检查服务、数据库和各宿主
```

自己的服务需要实现 `GET /health` 和 `POST /v1/spotlight`,请求与响应格式见 `src/scorer.rs`。

重启宿主后生效。升级 ztk 后重新运行一次 `ztk install`。没有服务地址或服务不可用时,改按首尾位置裁剪,不会中断 agent。

`ztk install claude` 和 `ztk install codebuddy` 会在 `~/.claude/settings.json`、`~/.codebuddy/settings.json` 里加一条权限,只允许读取存档目录。

各宿主的限制:

- Claude Code 不允许替换失败命令的输出,这类输出保持原样;它自己给 `Read` 的行编号,所以 `Read` 只能裁成连续的一段:约占文件的三分之一,至少 2,500 token,另附其他相关位置的行号。用 `offset`、`limit` 指定的范围和再次整读的文件不裁。
- opencode 只支持 2.x,插件装在 `~/.config/opencode/plugins/ztk.ts`。

## 使用

| 命令 | 作用 |
|---|---|
| `ztk` | 终端界面:实时调用、裁剪详情、统计;按 `l` 登录蔷薇云 |
| `ztk login [--url 地址]` | 用蔷薇云账号登录(默认 `https://qwld.cn`),自动开通 Rosehip(蔷薇云上的评分服务)、创建本机密钥并写入配置;也可直接在 TUI 里登录 |
| `ztk stats` | 节省的 token,已扣除读回的部分 |
| `ztk show 12`、`ztk show 12:30-80` | 查看某次调用及被隐藏的行 |
| `命令 \| ztk shape --command '命令' --intent '要找什么'` | 不经宿主,直接试裁剪 |
| `ztk prune` | 清理旧记录和存档 |
| `ztk uninstall` | 移除宿主里的配置 |

裁剪后的输出中,`… [A-B]` 表示省略的行,`↺ :A-B` 表示之前已经给过的行,末行 `[cut: 路径]` 是原文。

## 配置

`~/.config/ztk/config.toml`,环境变量 `ZTK_URL` 和 `ZTK_TOKEN` 优先;登录时未指定 `--url` 则依次取 `ZTK_CLOUD_URL`、上次保存的蔷薇云地址和默认的 `https://qwld.cn`。

| 字段 | 默认 | 含义 |
|---|---|---|
| `url`、`token` | 空 | 服务地址和令牌;公网地址必须用 https |
| `api` | `edge17` | 服务接口:`edge17` 直连评分服务,`qwld-cloud` 使用蔷薇云网关路径,令牌为 API 密钥(`qk_…`) |
| `timeout_ms` | 3000 | 单次排序的基础时限,每行另加 4 ms,一次调用最多 15 秒 |
| `tools` | `["*"]` | 要裁剪的工具 |
| `pin_top` | 2 | 得分最高的几行一定保留;0 与 omp 完全一致 |
| `seen` | true | 折叠模型已经看过的行 |
| `redact` | true | 发送前遮盖密钥和口令 |
| `deny` | 密钥类文件 | 匹配的路径或命令不发送也不裁剪 |
| `holdout`、`score_free` | 0 | 对照实验:按比例保留原文,或不排序直接裁剪 |
| `keep_days` | 14 | 原文保留天数 |

## 隐私

工具输出、命令和当前请求会发给你配置的服务。`redact` 能遮盖常见格式的密钥,但不能保证全部识别,敏感路径请写进 `deny`。

`ztk login` 只把密码发送到你指定的 HTTPS(或本机/内网)地址;登录后只保存新创建的 API 密钥,不保存密码,并注销控制台会话。

会话记录和原文在 `~/.ztk`,仅当前用户可读。

## 开发

```sh
cargo nextest run                       # 含 87 项与 omp 的逐项对照
bun tests/parity/generate.ts            # 用 omp 19.8.14 重新生成对照样本
```

生成对照样本需要 Bun。`src/shape/` 是移植代码,改动前先看对照测试;`src/hosts/` 是各宿主的适配;pi 与 omp 共用扩展 `assets/ztk.ts`,opencode 用插件 `assets/opencode.ts`,Claude Code 与 WorkBuddy CLI 共用 `src/hosts/hook.rs` 的 hook 流程。

## 许可

MIT,见 `LICENSE`。移植自 omp 的部分保留其 MIT 版权声明,见 `LICENSE-omp`。
