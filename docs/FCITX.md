# Linux 上使用行鹤

行鹤作为 Fcitx 5 原生输入法插件运行。一个 Fcitx 进程加载一份模型，输入框分别维护组合状态。候选窗跟随 Fcitx 的主题和布局。插件在本机完成解码、选词和学习。

GTK/Qt/Electron、X11/XWayland/原生 Wayland 的区别、光标单位及回归命令见[桌面兼容性审查与验证](FCITX-COMPATIBILITY.md)。

## Ubuntu 24.04 和 26.04

行鹤支持 Fcitx 5.1.7 及以上版本。Ubuntu 24.04 的 5.1.7 和 26.04 的 5.1.19 都可以从系统仓库安装。两个版本的 x86_64 桌面可以共用在 Ubuntu 24.04 上构建的插件包。

首次配置 Fcitx 5 时，在桌面终端运行以下命令。用当前用户执行 `im-config`，然后注销并重新登录。

```sh
sudo apt update
sudo apt install fcitx5 fcitx5-config-qt fcitx5-frontend-all im-config
im-config -n fcitx5
```

已有 Ubuntu 安装包可直接按[安装和启用](#安装和启用)操作。插件目录在 Ubuntu x86_64 上是 `/usr/lib/x86_64-linux-gnu/fcitx5/`，Arch Linux 的 `/usr/lib/fcitx5/` 包无法直接使用。

## 构建

在目标发行版安装 Fcitx 5、对应的 Core 开发包、Rust 稳定版、支持 C++20 的编译器、`pkg-config`、GNU tar、gzip 和 coreutils。Ubuntu 上安装编译依赖可运行 `sudo apt install build-essential pkg-config libfcitx5core-dev`。可先用以下命令确认开发包和运行时版本。

```sh
pkg-config --modversion Fcitx5Core
fcitx5 --version
```

安装 curl 后，在仓库根目录用普通用户下载配套模型并打包。已有[自行训练的模型](TRAINING.md)时跳过下载。

```sh
cargo xhim fetch-model
cargo xhim package
```

产物为 `release/xhim-<版本>-fcitx5-<架构>.tar.gz`，包含插件、Fcitx 注册文件、折纸鹤图标、模型与许可文件。打包时从 `pkg-config` 读取当前发行版的库目录结构，保留 `lib`、`lib64` 或多架构目录。安装包面向标准 `/usr` 布局。跨发行版或处理器架构使用时，请在目标环境重新打包。

打包会在临时目录启动隔离的 `fcitx5`，加载待发布的插件和模型，通过模拟 InputContext 逐键验证预编辑、分词、选词、翻页、分步造词、调频输入、数字、标点、焦点和敏感输入框。退出后重新打开临时个人词库，检查造词结果。验证通过才生成安装包。测试模块和临时词库均留在打包进程的临时目录，结束后自动删除。真实桌面的工具包、协议和候选窗定位按兼容性文档单独验收。

如果只需要编译共享库，可运行 `cargo build --locked --release -p xhim-fcitx`。完整安装还需要包里的配置、图标和模型。

## 安装和启用

1. 确认当前桌面已使用 Fcitx 5。升级时先完成输入并退出正在运行的 Fcitx 5。
2. [发布页](https://github.com/jinglekang/xhim/releases/latest)提供带 `ubuntu` 和 `arch` 标记的独立包。Ubuntu 24.04 和 26.04 共用 `ubuntu` 包。将下例中的路径换成对应发行版的安装包，检查内容后再解包到系统目录。

   ```sh
   package=xhim-0.1.4-fcitx5-ubuntu-x86_64.tar.gz
   tar -tzf "$package"
   sudo tar --no-overwrite-dir -xzf "$package" -C /
   ```

3. 启动 Fcitx 5，运行 `fcitx5-configtool` 打开配置工具，在输入法列表中添加「行鹤输入法」（XHIM）。找不到时取消「仅显示当前语言」过滤。
4. 切换到行鹤，在文本编辑器中输入 `nihc`，按空格应得到「你好」。再试 `aidamoxk` 和 `ciku`，首选分别为「AI大模型」和「词库」。

## 输入

| 操作 | 按键 |
| --- | --- |
| 中文与纯英文切换 | 使用 Fcitx 的输入法切换键，在行鹤和键盘布局间切换 |
| 选候选 | ↑、↓ 移动高亮，空格确认，1–5 或鼠标选中当前页的候选 |
| 翻页 | PageUp、PageDown，或 `-`、`=` |
| 原样输入、取消 | Enter 输入原始按键，Esc 取消组合 |
| 编辑 | ←、→、Home、End 移动，配合 Shift 选区，Backspace 或 Delete 删除 |
| 锁定和解锁 | F2 锁定，Shift + F2 解除锁定 |
| 数字直输 | 组合中按 F3 切换。例如 `wohxle` → F3 → `100yr` → 空格，得到「我花了100元」 |

输入 `xkhe`，依次选「行」和「鹤」，整词上屏后即可记住「行鹤」。选择前缀后可以用退格撤回这一步。切走焦点或取消组合会清空未提交的内容。应用支持行内预编辑时，拼音和切分显示在输入框内，其他情况显示在候选面板。

## 个人数据与排查

- 主动改选并上屏后，单字只在单独输入时调频，中文词和中英词组可在连打时参与排序。超过 16 键的组合只学习可明确区分的改选词段。[调频规则](WINDOWS.md#常用词调频)与 Windows 端一致。
- 个人词库和调频数据保存在 Fcitx 用户数据目录下的 `xhim/user.db`，默认是 `~/.local/share/fcitx5/xhim/user.db`。数据库打不开时仍可使用基础模型，可查看同目录下 `logs/xhim.log` 的诊断信息。
- 应用提供周围文本时，行鹤只在组合开始或转换独立标点时读取选区前最多 64 个字符。密码、敏感和禁用输入法的输入框直接透传，切换到这些状态会取消现有组合。
- 输入法列表缺少行鹤时，检查 `/usr/share/fcitx5/addon/xhim.conf` 和 `/usr/share/fcitx5/inputmethod/xhim.conf`。可选中却无法输入时，检查 `/usr/share/fcitx5/xhim/` 的模型是否完整，以及 `$(pkg-config --variable=libdir Fcitx5Core)/fcitx5/libxhim_fcitx.so` 是否位于当前系统的插件目录。
- 卸载时先在配置工具中移除行鹤并退出 Fcitx 5，按原安装包的文件清单删除行鹤专属文件。保留共享目录，个人词库可单独备份或删除。
