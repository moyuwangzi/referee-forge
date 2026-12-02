<p align="center">
  <img src="packaging/referee-forge.png" width="112" alt="Referee Forge 图标">
</p>

<h1 align="center">Referee Forge · 论文对抗审稿</h1>

<p align="center">
  <a href="README.md">English</a> · <b>简体中文</b>
</p>

<p align="center">
  在期刊审稿之前，先让论文过一遍“同行评审”。<br>
  一个 AI agent 扮演<b>审稿人</b>，另一个扮演<b>作者</b>，围绕你的论文和数据一轮轮交锋，最后由<b>编辑</b>给出结论。
</p>

---

![对抗过程](docs/screenshots/debate.png)

## 它做什么

把初稿（LaTeX、Markdown 或纯文本）和论文所用的数据（可选）交给 Referee Forge，它会运行一个对抗循环：

1. **审稿人**：像真正的审稿人那样评估论文
   - **研究质量**：方法是否有效，数据是否可靠，结论是否成立、解读是否合理；
   - **创新与意义**：是否原创，是否重要，是否契合目标期刊；
   - **改进建议**：文字或图表不清楚的地方、应补充的实验或分析、遗漏的重要参考文献；
   - **给编辑的建议**：接收 / 小修 / 大修 / 拒稿，附评分和只给编辑看的意见。

   审稿人可以**在你的数据上运行 Python**，核对论文里的数字。
2. **作者**：逐条回应。审稿人说得对就修改论文，不对就拿证据反驳。新的分析写成脚本放在论文旁边。不允许编造：缺的引用标为 `[CITATION NEEDED]`，需要新数据才能做的事会列出来留给你决定。
3. **复审**：审稿人逐条检查作者的回复，把每个问题标为已解决、部分解决、未解决或接受反驳，并且不能临时加码新要求。
4. **编辑**：对抗结束后写出 `decision.md`，包括最终决定、论文改了什么、对每个争议点的裁决，以及只有你这个真正的作者才能决定的事项。

结束条件：审稿人建议接收，或达到最大修改轮数。另有两个可选的提前结束条件：出现**僵局**（同一批重大问题连续两轮未解决），或**只剩小修问题**。

所有工作都在会话目录里的论文副本上进行，原稿不会被改动。

## 功能

- **直接用你电脑上已有的 agent。** 以无界面方式调用已安装的命令行 agent，用这些 agent 不需要额外的 API key：

  | Agent | 状态 |
  |---|---|
  | Claude Code（`claude`） | 已支持 |
  | Codex（`codex`） | 已支持 |
  | Antigravity（`agy`） | 已支持 |
  | pi（`pi`），可用 pi 支持的任何服务商 | 已支持，运行在 `bwrap` 沙箱中 |
  | OpenCode（`opencode`），可用 OpenCode 支持的任何服务商 | 已支持，运行在 `bwrap` 沙箱中 |
  | Gemini CLI、GitHub Copilot CLI、Cursor CLI、Qwen Code、Kimi CLI、Amp、Droid、Goose、Crush | 会列出并检测是否已安装，暂未适配 |

  模型和推理强度都从下拉框里选，选项由各个 CLI 自己提供。
- **也可以接任意 LLM API（备用方案）。** 内置一套最简工具循环（读写文件、运行 Python），支持 OpenAI 兼容接口和 Anthropic API。预置了 DeepSeek、Anthropic、OpenAI、Gemini、xAI、OpenRouter、Moonshot（Kimi）、通义千问（百炼）、智谱 GLM、豆包（火山方舟）、硅基流动和 Ollama。点「获取模型」即可列出该接口提供的模型。Key 从环境变量读取，不会被保存。
- **两边可以用不同的 agent。** 审稿人和作者可以是不同的 agent 或模型，比如 Claude Code 审稿、Codex 改稿。
- **人可以随时介入。** 每轮之间可以暂停，看过问题和改动后，以真正作者的身份给任一方下指示。
- **问题追踪**贯穿各轮。每次修订都有**彩色 diff** 和 `latexdiff`，还有**评分变化**，每一步都显示**耗时、token 用量和费用**。
- **终稿对比。** 对抗结束后可以对比原稿和终稿：LaTeX 生成并编译 `latexdiff` PDF，Markdown/纯文本生成逐词标出增删的网页。
- **一键写回原稿。** 把终稿写回你的论文目录，被替换的文件先备份为 `文件名.bak`；如果对抗期间你改过原稿，会提前提醒。
- **默认安全。** agent 只能编辑文件并运行一份白名单里的命令（Python、LaTeX 工具等），「完全自动」需要手动开启。pi 没有自己的权限机制，所以放在沙箱里运行，只能写会话目录。除非你要求，agent 不会把这些运行存进它们自己的历史记录。
- **可以中断后恢复。** 所有状态都存在磁盘上，停止或崩溃后能从断点继续。
- **原生应用，速度快。** 用 Rust 和 [GPUI](https://www.gpui.rs/)（Zed 编辑器的界面框架）编写，不是网页应用。
- **界面支持 5 种语言**：English、简体中文、Español、Français、Русский。报告可以用论文本身的语言，也可以指定英文或中文。
- **无界面命令行版**，方便写脚本或在服务器上运行。

| 新建对抗 | 问题追踪 |
|---|---|
| ![新建对抗](docs/screenshots/new-debate.png) | ![问题追踪](docs/screenshots/issues.png) |

## 安装

### Linux：AppImage（推荐）

从[最新版本](https://github.com/moyuwangzi/referee-forge/releases/latest)下载 `Referee_Forge-<版本>-x86_64.AppImage`，然后运行：

```bash
chmod +x Referee_Forge-*-x86_64.AppImage
./Referee_Forge-*-x86_64.AppImage
```

适用于 glibc 2.35 及以上的 x86-64 Linux（Ubuntu 22.04+、Debian 12+、Fedora 36+、Arch 等），Wayland 和 X11 都可以，需要能正常工作的显卡驱动（推荐 Vulkan）。同一个文件里也带了命令行版：`./Referee_Forge-*.AppImage --cli --help`。

如果系统没有 FUSE，运行时加上 `--appimage-extract-and-run`。

### Windows（预览版）

从[最新版本](https://github.com/moyuwangzi/referee-forge/releases/latest)下载 `Referee_Forge-<版本>-x86_64-windows.zip`，解压到任意位置，双击 `referee-forge.exe` 即可，不需要安装。压缩包里还有命令行版 `referee-forge-cli.exe`。

Windows 版目前是**预览版**：每次都会在 Windows 上自动编译并跑单元测试，但还没有在真实的 Windows 桌面上充分试用过，遇到问题欢迎[提 issue](https://github.com/moyuwangzi/referee-forge/issues)。程序没有代码签名，第一次运行时 SmartScreen 可能会弹「已保护你的电脑」，点「更多信息 → 仍要运行」即可。bwrap 沙箱（pi 和 API 模式下的 Python 用）只有 Linux 有。

### 还需要

- **至少一个 agent CLI（推荐）**：安装上面任一已支持的命令行 agent（Claude Code、Codex、Antigravity 或 pi）并登录。Referee Forge 本身不实现 agent，而是调用这些成熟的工具；真正干活的是它们：读写整个 LaTeX 项目、运行和调试分析脚本、管理长上下文、出错重试、权限控制。审稿和改稿的质量主要来自这里。
- *API 模式只是备用方案*，用于没有对应 CLI 的模型。它内置的工具循环刻意做得很简单（只能读写文件和运行 Python），核查和改稿的深度会明显不如 agent CLI。想用某个特定模型时，优先选支持它的 CLI，比如 pi 可以接 DeepSeek、OpenRouter、Ollama 等很多服务商。
- **Python 3** 和常用科学计算包（numpy、pandas、scipy 等），如果希望 agent 核对你的数据。
- 可选：`bubblewrap`（`bwrap`），pi 和 API 模式下的 Python 沙箱要用；`latexdiff`，生成 LaTeX 差异；`git`，生成文本差异。

### 从源码编译

```bash
git clone https://github.com/moyuwangzi/referee-forge.git
cd referee-forge
cargo run --release -p rf-app        # 桌面程序
cargo run --release -p rf-cli -- --help
```

Rust 工具链版本固定在 `rust-toolchain.toml`，rustup 会自动安装。Debian/Ubuntu 上还需要：`libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libx11-xcb-dev libfontconfig1-dev`。运行 `packaging/build-appimage.sh` 可以打包 AppImage。

## 使用

### 桌面程序

1. 点「新建对抗」，选择初稿和（可选的）数据目录。如果是 `.tex`，会复制整个论文目录，包括图片、`.bib` 和子文件。
2. 填写目标期刊和研究领域，它们决定审稿人的标准和专业背景。
3. 为两边各选一个 agent（或 API），设定轮数和报告语言。
4. 点「开始对抗」，就能看到双方的工作过程。随时可以打开「问题追踪」「修订稿」「编辑结论」查看。
5. 结束后，在「编辑结论」页可以生成原稿与终稿的对比，也可以点「应用到原稿目录…」把终稿写回。

可以先用自带的例子试试：`examples/sleep_study/paper.md` 加 `examples/sleep_study/data/`。这篇论文故意夸大了自己的数据（论文写 r = 0.71，CSV 算出来是 0.43），还用问卷数据下因果结论。好的审稿人应该两处都能抓出来。

### 命令行

```bash
referee-forge-cli run paper/main.tex --data paper/data \
    --reviewer claude --author codex --rounds 3 --lang zh \
    --venue "物理学报" --field "宇宙学"

referee-forge-cli list            # 列出会话
referee-forge-cli resume <目录>   # 继续一个中断的会话
referee-forge-cli compare <目录>  # 生成原稿与终稿的对比
referee-forge-cli apply <目录>    # 把终稿写回论文目录（会先确认；原文件改名为 .bak）
```

可选的 agent：`claude`、`codex`、`agy`、`pi`、`deepseek`（API，读 `DEEPSEEK_API_KEY`）、`anthropic-api`（读 `ANTHROPIC_API_KEY`）。全部选项见 `referee-forge-cli run --help`。

### 数据存放位置

- **数据库**：所有会话都在这里，默认 `~/paper-rf/sessions`。可以在「设置」里更改：已有会话会被复制到新位置，之后会问你是否删除旧目录。环境变量 `$PAPER_RF_HOME` 的优先级高于设置。
- **设置**：`~/.config/paper-rf/settings.json`。

每个会话目录里有：
- 论文的各个版本（`versions/v0`、`v1`……）；
- 每轮的审稿意见和作者回复（`rounds/rN/…`，Markdown 和 JSON 各一份）；
- 差异文件、agent 的原始日志；
- 编辑结论 `decision.md`。

## 注意

AI 审稿人有用，但不是权威。它可能漏掉问题，可能自信地说错，推荐的参考文献也需要核实。请把结果当作一次严格的投稿前预审，而不是最终判决：编辑的总结会列出所有需要你自己判断的地方。运行 agent 会产生费用。上面的示例通过 pi 使用 DeepSeek，花了约 0.3 美元。

## 状态

早期版本，但已经可用（v0.3）。Linux 是主要平台；Windows 为预览版（见上文）；macOS 还没有试过编译。欢迎提 issue 和 PR，尤其是适配更多的 agent CLI。
