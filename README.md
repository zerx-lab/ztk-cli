# ztk-cli

把编程 agent 的工具输出裁到当前调用需要的行。支持 pi、omp 和 WorkBuddy CLI(CodeBuddy Code)。

行由云端 edge17 排序(`../cloud`),裁剪在本机完成,规则移植自 omp 19.8.14 的 Spotlight(MIT,见 `LICENSE-omp`)。原文存在本机,agent 可以随时读回。

## 安装

```sh
cargo install --path .
printf %s "$TOKEN" | ztk config --url https://你的服务地址 --token-stdin
ztk install          # 找到的宿主全部安装;也可指定 pi、omp、codebuddy
ztk doctor           # 检查服务、数据库和各宿主
```

重启宿主后生效。升级 ztk 后重新运行一次 `ztk install`。没有服务地址或服务不可用时,改按首尾位置裁剪,不会中断 agent。

`ztk install codebuddy` 会在 `~/.codebuddy/settings.json` 里加一条权限,只允许读取存档目录。

## 使用

| 命令 | 作用 |
|---|---|
| `ztk` | 终端界面:实时调用、裁剪详情、统计 |
| `ztk stats` | 节省的 token,已扣除读回的部分 |
| `ztk show 12`、`ztk show 12:30-80` | 查看某次调用及被隐藏的行 |
| `命令 \| ztk shape --command '命令' --intent '要找什么'` | 不经宿主,直接试裁剪 |
| `ztk prune` | 清理旧记录和存档 |
| `ztk uninstall` | 移除宿主里的配置 |

裁剪后的输出中,`… [A-B]` 表示省略的行,`↺ :A-B` 表示之前已经给过的行,末行 `[cut: 路径]` 是原文。

## 配置

`~/.config/ztk/config.toml`,环境变量 `ZTK_URL` 和 `ZTK_TOKEN` 优先。

| 字段 | 默认 | 含义 |
|---|---|---|
| `url`、`token` | 空 | 服务地址和令牌;公网地址必须用 https |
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

会话记录和原文在 `~/.ztk`,仅当前用户可读。

## 开发

```sh
cargo nextest run                       # 含 87 项与 omp 的逐项对照
bun tests/parity/generate.ts            # 用 omp 19.8.14 重新生成对照样本
```

`src/shape/` 是移植代码,改动前先看对照测试;`src/hosts/` 是各宿主的适配;pi 与 omp 共用扩展 `assets/ztk.ts`。
