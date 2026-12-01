# 发版要准备的东西

后台的一键升级只认带签名的升级包。签名用一把钥匙：私钥只放在 GitHub 的密钥里，发版时用它签名；公钥编在程序里，客户的服务器用它验。

## 只做一次：生成签名钥匙

在**同一个终端窗口**里先后运行下面两条。需要先登录过 `gh`（`gh auth status` 能看到账号）。

第一条：生成钥匙，把私钥直接交给 GitHub。私钥不会出现在屏幕上，也不会写进任何文件。

```bash
K=$(openssl genpkey -algorithm ed25519) && printf '%s\n' "$K" | gh secret set UPGRADE_SIGNING_KEY --repo Michaelzhao9/cms-harness
```

第二条：只打印公钥，一行 64 个字符（0–9 和 a–f），然后让这个窗口忘掉私钥。

```bash
printf '%s\n' "$K" | openssl pkey -pubout -outform DER | tail -c 32 | xxd -p -c 32; unset K
```

把这一行 64 个字符发给正在写升级功能的那个会话，它会编进程序。公钥不用保密。

要知道的三件事：

- 第二条如果报错、没有打印出 64 个字符，说明两条不是在同一个窗口里运行的。在一个窗口里把两条重新运行一遍就行，新钥匙会顶掉刚才那把。
- **第一个带升级功能的版本发出去以后，不要再运行第一条。** 那会换掉钥匙，已经装好的服务器只认原来那把，之后的升级包它们都会拒绝。
- 私钥只在 GitHub 里，取不出来。以后想再看公钥：每次发版的日志里“检查”那一段会打印它。

检查是否放好了（应该能看到 `GITEE_TOKEN` 和 `UPGRADE_SIGNING_KEY` 两行）：

```bash
gh secret list --repo Michaelzhao9/cms-harness
```

另外确认 GitHub 账号开着两步验证：能登录这个账号的人就能用这把钥匙发版。

## 每次发版前：改 `release.json`

仓库根目录的 `release.json` 是这一版给客户看的说明，和 `Cargo.toml` 里的版本号一起改：

```json
{
  "version": "0.6.0",
  "security": false,
  "back_to": "0.5.0",
  "notes": { "zh": "一句话说明这一版", "en": "One line about this release" }
}
```

- `version`：这一版的版本号，不带 `v`。
- `security`：这一版修了安全问题就写 `true`，后台会标出来。
- `back_to`：升级以后最低还能退回到哪一版。这一版没有删过数据库里的东西，就把这一行整个去掉。
- `notes`：中文、英文各一句，后台的“有新版本”那里显示。

忘了改也不要紧：版本号和标签对不上，发版会在最开始停下，什么都不会发出去。

## 发版没成功时

打开 GitHub 仓库的 Actions 页面，看是哪一步红了，那一步的第一行红字写着原因。

- “检查”这一段红了：什么都没有发出去。要改的是仓库里的文件（比如 `release.json`），改好以后把标签重新打在新的提交上；只是密钥没放好，放好以后点右上角的 Re-run failed jobs。
- “发布”这一段红了（多半是传 Gitee 时网络断了）：点右上角的 Re-run failed jobs，它会从头把这一段重做一遍，重做多少次都可以。
