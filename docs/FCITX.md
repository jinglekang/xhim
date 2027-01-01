# Linux 上使用行鹤

行鹤作为 Fcitx 5 原生输入法插件运行。一个 Fcitx 进程加载一份模型，输入框分别维护组合状态。候选窗跟随 Fcitx 的主题和布局。插件在本机完成解码、选词和学习。

## 安装

从[发布页](https://github.com/jinglekang/xhim/releases/latest)下载对应系统的 x86_64 安装包。包内已含插件、注册文件、图标、离线模型和数据许可。以下命令在下载目录执行，通配符只应匹配一个版本。

### Ubuntu 24.04 和 26.04

两个版本共用在 Ubuntu 24.04 上构建的 `.deb`。APT 会从系统软件源安装缺少的运行依赖。

```sh
sudo apt update
sudo apt install ./xhim-*-fcitx5-ubuntu-x86_64.deb
```

首次使用 Fcitx 5 时，用当前用户执行 `im-config -n fcitx5`，然后注销并重新登录。如果系统关闭了推荐包安装，可用 `sudo apt install fcitx5-config-qt fcitx5-frontend-all im-config` 补齐桌面组件。

### Arch Linux

```sh
sudo pacman -U ./xhim-*-fcitx5-arch-x86_64.pkg.tar.zst
```

pacman 会安装缺少的运行依赖。需要图形配置工具时可运行 `sudo pacman -S --needed fcitx5-configtool`。首次使用 Fcitx 5 时，按[桌面环境的设置方式](https://wiki.archlinux.org/title/Fcitx5)启用框架。

## 启用行鹤

安装包只部署系统文件，保留当前用户的输入法列表和桌面设置。

1. 启动或重新启动 Fcitx 5，运行 `fcitx5-configtool`，在输入法列表中添加「行鹤输入法」（XHIM）。找不到时取消「仅显示当前语言」过滤。
2. 切换到行鹤，在文本编辑器中输入 `nihc`，按空格应得到「你好」。再试 `aidamoxk` 和 `ciku`，首选分别为「AI大模型」和「词库」。

## 升级和卸载

升级前先结束正在输入的内容并退出 Fcitx 5。下载新版后重复对应系统的安装命令，再启动 Fcitx 5。已经添加过的行鹤无需重复添加。从 GitHub 下载的本地包不会随系统自动更新。

卸载时先在配置工具中移除行鹤并退出 Fcitx 5。Ubuntu 运行 `sudo apt remove fcitx5-xhim`，Arch Linux 运行 `sudo pacman -R fcitx5-xhim`。两者都会保留个人词库。

## 构建

使用 Rust 稳定版、Cargo 和 Fcitx 5.1.7 及以上版本。在目标发行版安装构建依赖。

```sh
# Ubuntu
sudo apt install build-essential dpkg-dev pkg-config curl fcitx5 libfcitx5core-dev

# Arch Linux
sudo pacman -S --needed base-devel curl fcitx5
```

先准备当前源码对应的[三份模型文件](TRAINING.md#导出和部署)。0.3.0 开发分支需要带整句 Transformer 的本地模型。发布版源码可运行 `cargo xhim fetch-model` 获取对应版本的模型。在仓库根目录以普通用户执行打包命令。

```sh
cargo xhim package
```

构建命令按 `/etc/os-release` 识别当前系统，从 `pkg-config` 读取 Fcitx 插件目录。版本来自 Cargo 工作区。

| 构建环境 | 打包工具 | x86_64 产物 |
| --- | --- | --- |
| Ubuntu | `dpkg-shlibdeps`、`dpkg-gencontrol`、`dpkg-deb` | `release/xhim-<版本>-fcitx5-ubuntu-x86_64.deb` |
| Arch Linux | `makepkg` | `release/xhim-<版本>-fcitx5-arch-x86_64.pkg.tar.zst` |

打包后从成品提取插件和模型，启动隔离的 Fcitx 5 进程，逐键验证预编辑、行鹤排首位时的中英切换与模式提示、其他排列下的全局切换、Shift 原样上屏、分词、选词、翻页、分步造词、调频、数字、标点、前文读取与缺失、焦点和敏感输入框。退出后重新打开临时个人词库检查造词结果。验证通过才向 `release/` 写入安装包。测试模块和临时词库不会进入安装包。GitHub Release 工作流还会用对应的包管理器验证安装和卸载。

只编译共享库可运行 `cargo build --locked --release -p xhim-fcitx`。完整安装还需要包里的配置、图标和模型。

## 设置

打开 `fcitx5-configtool`，选中「行鹤输入法」，点击配置按钮。「附加组件」里的行鹤配置也指向同一份设置。Shift 开关保存后立即生效。每页候选数和邻键纠错从下一次输入开始生效，当前拼音、候选和选中位置保持不变。

| 设置 | 默认值 | 用法 |
| --- | --- | --- |
| 每页候选数 | 0 | 0 跟随 Fcitx「全局选项 → 行为 → 缺省每页候选词」，通常为 5。设置 1–10 只影响行鹤。 |
| 邻键纠错 | 开启 | 允许相邻按键误触时给出纠正候选。例如把 `nihc` 误按成 `nuhc` 时仍能选到「你好」。 |
| 单按 Shift 切换中英文 | 开启 | 行鹤排在当前组首位时生效。关闭后，各输入框恢复中文混输，单按 Shift 仍可将正在输入的按键原样上屏。 |

配置保存在 `$XDG_CONFIG_HOME/fcitx5/conf/xhim.conf`，默认是 `~/.config/fcitx5/conf/xhim.conf`。手动编辑文件后需重新加载行鹤插件配置或重启 Fcitx 5。

## 输入

| 操作 | 按键 |
| --- | --- |
| 中文与纯英文切换 | 行鹤排在当前组首位时，默认单按左 Shift 或右 Shift。排在其他位置时，使用 Fcitx 的切换键。 |
| 选候选 | ↑、↓ 移动高亮，空格确认。按数字键或用鼠标选择当前页的候选，第 10 项按 0。 |
| 翻页 | PageUp、PageDown，或 `-`、`=` |
| 原样输入、取消 | 按 Enter 将整串按键原样上屏，保持中文模式。按 Esc 取消。 |
| 编辑 | ←、→、Home、End 移动，配合 Shift 选区，Backspace 或 Delete 删除 |
| 锁定和解锁 | F2 锁定，Shift + F2 解除锁定 |
| 数字直输 | 小键盘和超出每页候选数的数字直接输入。组合中按 F3 可切换为全部数字直输。例如 `wohxle` → F3 → `100yr` → 空格，得到「我花了100元」。 |

### 中英文切换

**行鹤排在当前组首位**时，无论后面是否还有其他输入法，都能在行鹤内切换中英文，无需添加英文键盘。单按左 Shift 或右 Shift，松开后在中文混输和英文直通之间切换。英文模式下字母、数字和标点直接交给应用，不弹候选窗。新输入上下文默认用中文，回到原来的输入上下文时保留它的模式。

切换时，Fcitx 默认在光标附近短暂显示「中」或「英」。关闭紧凑提示后显示「中文混输」或「英文直通」。这些提示遵循 Fcitx 全局显示设置。希望每次回到输入框也看到模式时，可在 `fcitx5-configtool` 的「全局选项 → 行为」中开启「在焦点更改时显示输入法信息」。

托盘支持文字标签时显示「中」或「英」，使用图标时分别为行鹤和键盘，实际样式取决于桌面面板。

输入 `Code,GitHub!` 后单按 Shift，整串按原始大小写和标点上屏。默认接下来输入英文，关闭「单按 Shift 切换中英文」后继续中文混输。没有正在输入的内容时，关闭该选项后单按 Shift 不切换模式或输入法。按 Enter 始终只原样提交这一次。按住 Shift 输入字母、符号或选择文本都不会触发切换。

**行鹤不在当前组首位**时，没有组合内容的 Shift 由 Fcitx 处理。有组合时单按 Shift 只原样上屏，继续使用行鹤。要用左 Shift 临时切到英文键盘，在 `fcitx5-configtool` 将英文键盘排到组内首位，再在「全局选项 → 热键」中将「临时切换输入法」（5.1.7 称为「临时在当前和第一个输入法之间切换」）设为左 Shift。

输入 `xkhe`，依次选「行」和「鹤」，整词上屏后即可记住「行鹤」。选择前缀后可以用退格撤回这一步。切走焦点或取消组合会清空未提交的内容。应用支持行内预编辑时，拼音和切分显示在输入框内，其他情况显示在候选面板。

已有双键单字自定义词时，可以在连打中单独选这个字，也可以重复输入同一组按键。例如 `en` 对应「嗯」时，输入 `enen` 可直接选「嗯嗯」。同码整词保留原有首选。

支持候选菜单的面板中，可以右键点击自定义词，选择「删除自定义词」。整词或分步选词时单独列出的前缀都可以删除。按键和已选片段保留，候选自动刷新。模型仍可推荐同样的文字，调频记录保持不变。Delete 仍用于向后删除按键。

行鹤在构建时检测 Fcitx 的候选操作接口。[Fcitx 5.1.24 的经典面板](https://github.com/fcitx/fcitx5/blob/5.1.24/src/ui/classic/candidatemenu.cpp)已支持右键菜单。使用不支持菜单的面板，或使用基于 Ubuntu 24.04 构建的通用 DEB 包时，不会显示该操作。

## 连续输入

使用空白个人词库时，单独输入 `ma` 首选应为「马」。先上屏「好」再输入 `ma`，「吗」和「嘛」应同时出现在前五，任一字排第一都合理。按空格应上屏当前首选。「能配置shift上屏」后应首选「吗」，「验证」后应首选「码」。

行鹤优先使用应用提供的真实前文，包括光标位于开头时的空前文。应用未提供周围文字，或上屏后尚未刷新旧内容时，行鹤会参考在同一输入框内由自己确认上屏的文字。停顿和取消未提交的拼音不影响这段前文。退格、Delete、左右键、Home 和 End 会在已知范围内更新光标和文字。

逗号、分号和冒号后仍会参考本句提到过的词。句号、问号和感叹号后按新句排序，删掉标点会重新参考之前的文字。例如在「同事下班了，」后输入 `tsui`，首选「同事」。换成「同事下班了。」后，首选「同时」。

没有拼音组合时，按回车结束当前消息的前文。切走焦点、重置输入框或粘贴等可能改变光标和正文的操作会暂停使用旧记录，等应用提供前文校正，或从下一次上屏重新开始。若应用复用同一输入框且没有通知聊天对象切换，也不提供周围文字，行鹤无法可靠识别这次切换。

## 查询版本

输入 `xhimver`，候选面板只显示当前行鹤版本和模型指纹。按 Esc 或空格关闭，按 Enter 原样输入 `xhimver`。

## 个人数据与排查

- 主动改选并上屏后，单字只在单独输入时调频，中文词和中英词组可在连打时参与排序。超过 16 键的组合只学习可明确区分的改选词段。[调频规则](WINDOWS.md#常用词调频)与 Windows 端一致。
- 个人词库和调频数据保存在 Fcitx 用户数据目录下的 `xhim/user.db`，默认是 `~/.local/share/fcitx5/xhim/user.db`。数据库打不开时仍可使用基础模型，可查看同目录下 `logs/xhim.log` 的诊断信息。
- 应用提供周围文本时，行鹤只在组合开始或转换独立标点时读取选区前最多 128 个字符。自行维护的前文按输入框隔离，只留在内存中，长度受引擎的上下文窗口限制。切换到密码、敏感或禁用输入法的输入框时，行鹤立即取消组合、丢弃该输入框的前文并透传按键。
- 输入法列表缺少行鹤时，检查 `/usr/share/fcitx5/addon/xhim.conf` 和 `/usr/share/fcitx5/inputmethod/xhim.conf`。可选中却无法输入时，检查 `/usr/share/fcitx5/xhim/` 的模型是否完整。Ubuntu 用 `dpkg -L fcitx5-xhim` 查看安装清单，Arch Linux 用 `pacman -Ql fcitx5-xhim`。

## 桌面兼容性验证

本地插件验证使用隔离的 HOME 和 XDG 目录。下面两项检查无需模型，分别覆盖引擎显示偏移和 Fcitx 客户端回调。

```sh
cargo test --locked -p xhim-engine display_offsets
bash crates/xhim-fcitx/tests/run-contract.sh
```

- 行鹤的预编辑光标按显示文本的 UTF-8 字节定位。Fcitx 的 `SurroundingText` 选区按 Unicode 字符定位。用含汉字、扩展区汉字和表情的选区检查正反向移动。
- 应用允许行内预编辑时，预编辑文字显示在输入框里，否则由面板显示。点击行内预编辑可能取消组合。移动组合光标请使用方向键。
- 桌面问题需记录应用使用的 GTK、Qt 或 Electron 版本和实际输入路径。X11、XWayland 的输入法模块与原生 Wayland 的 `text-input` 协议分别验证，重点看焦点切换、候选定位、前文和敏感框保护。
