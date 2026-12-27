# Fcitx 5 桌面兼容性审查与回归

审查日期：2026-12-27。基线为 `main` 的 `32985dae99ed4796db8553a943789deb2d5d69a1`，对照新增插件的 `05d5b83a835f65ea99e6225054bdc524c41dcaa3`。两者之间插件实现、公共 `Display` 转换及 TSF 调用路径未变；`tests.cpp` 增加过候选排序断言。本次不调整模型、排序、训练数据、个人词库格式或输入按键语义。

## 结论和发现

### P2：组合中切换 Preedit 能力不会立即迁移显示（已修复）

位置：`crates/xhim-fcitx/addon.cpp` 的 `Xhim::attach`、`render`。

原实现仅在下一次 `xhim_key` 返回 Preview 时选择行内或面板预编辑；能力变化监听只处理敏感输入。因此已有面板组合打开 Preedit 后，客户端收不到现有组合；关闭时，原来的 clientPreedit 仍留在面板结构中，客户端也未收到清空通知。

新 `capabilityRouting` 用例在原实现上失败于“打开能力后立即收到 sample”。修复在 AboutToChange 阶段先给旧客户端发送空预编辑，并迁移到面板；在 Changed 阶段按当前有效能力迁回行内。仅处理持有行鹤 Session 的输入框，不触碰其他引擎的预编辑，不重新调用解码器或改变选词。`setEnablePreedit(false/true)` 与直接设置能力位均覆盖。

### 已确认的限制：点击行内预编辑会取消组合

位置：`Xhim` 继承 `InputMethodEngineV2`，没有实现 `invokeActionImpl`。Fcitx 默认 `defaultInvokeActionBehavior` 会提交 `toStringForCommit()` 后 reset；行鹤所有预编辑段带 `DontCommit`，因而不提交，随后组合被清空。

这是来源可追踪的当前行为，不是 UTF-8 偏移算错，也不能宣称已支持鼠标定位预编辑光标。尤其 Qt 模块会把鼠标点击位置转换为 Unicode 字符索引传回 Fcitx；若以后实现该功能，需要另行定义“显示位置 → 原始键位置”的反向映射、分隔符和锁定前缀的点击语义。本次保留行为，仅在桌面验收中单列；未将取消行为包装为“移动成功”。

### 原有打包测试的边界

`tests.cpp` 直接调用模拟 InputContext，不经过 GTK/Qt、D-Bus、XIM、Wayland 或 compositor。它能验证模型与插件的逐键流程，但不能证明真实应用已收到清空通知、渲染光标或正确定位候选窗。

本次把 `updatePreeditImpl` 改为记录客户端实际收到的 Text，原有 `preedit()` 断言现在读回调快照；校验光标与每个样式片段都位于合法 UTF-8 边界。`deleteSurroundingTextImpl`、`forwardKeyImpl` 改为遇到调用即失败，防止静默吞掉意外操作。没有重复已有逐键、翻页、分步选词、焦点和敏感框测试。

## 光标和选区的单位核对

| 边界 | 单位及转换 | 结论 |
| --- | --- | --- |
| `Preedit` / `Input.cursor` | 原始 ASCII 键的字节位置 | 不能直接当作显示光标；锁定前缀和分隔符会改变显示长度 |
| `Display.stops` / `byte_selection` | UTF-8 显示字节位置 | Linux View 的 start/end/cursor 使用此路径；选区排除两端显示分隔符 |
| `Display.selection` → `server.rs` → IPC Preview → TSF | 按显示字节边界切片，再 `encode_utf16().count()` | Windows 仍是 UTF-16，未改成把 Linux 字节数直接交给 TSF；TSF SetText 也使用 UTF-16 |
| Fcitx `Text::setCursor` / 格式片段 | UTF-8 字节 | `render` 的 substr 和 setCursor 单位一致 |
| Fcitx `SurroundingText::cursor/anchor` | Unicode 字符数，不是字节或 UTF-16 | `preceding` 用 min(cursor, anchor)，再用 ncharByteLength 截取选区前最多 64 个字符，方向与多字节字符处理正确 |
| Fcitx GTK 3/4 模块 | 将 Fcitx 字节光标转换为字符位置；样式范围按 UTF-8/Pango 处理 | 插件不应额外再做一次“字节转字符” |
| Fcitx Qt 5/6 模块 | 截取 UTF-8 前缀，再用 QString 长度转成 UTF-16 | 插件不应先转 UTF-16，否则中文及非 BMP 字符处会二次转换 |
| XIM frontend | 将 Text 字节光标转为字符数 | X11/XWayland 的 XIM 路径由 Fcitx 负责；缺少行内预编辑能力时显示面板 |
| Wayland frontend | 协议文字和索引使用 UTF-8 字节；收到 surrounding 后转为 Fcitx 字符索引 | 插件不直接处理协议序列号、done/commit 或屏幕坐标 |

例如“行𠮷🙂”末尾分别是 UTF-8 **11** 字节、UTF-16 **5** 单元、Unicode **3** 个字符。组合附加符也不能按视觉字形个数计算。新 Rust 用例通过实际 Preedit 锁定前缀构造显示，覆盖上述差异，以及锁定前缀暴露回原始键、跨分隔符选区。它不加载模型、不依赖候选名次。

Fcitx 的 Text 带一个光标位置和样式高亮。GTK/Qt 模块的高亮不等于编辑器原生选区；部分 Wayland frontend 会把高亮范围映射为 preedit cursor_begin/end，方向表达不一定与模块路径相同。例如 Fcitx 5.1.7 的 input-method-v2 路径只在 cursor 位于高亮起点时扩展终点。因此正向、反向 Shift 选择都必须实测，不能因底层字节数正确就宣称视觉完全一致。

## 自动回归命令

在仓库根目录执行。Fcitx 开发包须满足 >= 5.1.7，C++ 编译器须支持 C++20。

```bash
# 不需要任何模型，测试真实 Display 构造与双平台偏移。
cargo test --locked --target-dir target/codex -p xhim-engine display_offsets

# 不需要模型；编译生产 addon.cpp，并注入确定性 FFI 返回值。
bash crates/xhim-fcitx/tests/run-contract.sh

# 可选的回调生命周期检查；通常应保留默认泄漏检测。
CXXFLAGS='-fsanitize=address,undefined -fno-omit-frame-pointer -g' \
  UBSAN_OPTIONS=halt_on_error=1 \
  bash crates/xhim-fcitx/tests/run-contract.sh

cargo build --locked --target-dir target/codex -p xhim-fcitx
cargo clippy --locked --target-dir target/codex \
  -p xhim-engine -p xhim-fcitx --all-targets -- -D warnings
```

contract 测试直接驱动生产 C++ 桥接，使用真实 Fcitx InputContext/Text 和客户端回调，但以固定 FFI View 替代 Rust 解码器。覆盖 UTF-8 分段、正反向光标、64 字符 Unicode surrounding/反向选区/无效 surrounding、回调重入 reset、提交时逻辑 destroy，以及显示能力即时迁移。它不是工具包或桌面协议的端到端测试，也不验证真实物理释放 InputContext 内存的场景。

脚本通过临时 HOME/XDG 目录隔离数据，禁用全部外部 add-on，不连接桌面或会话总线。Fcitx 的 `Couldn't find keyboard-us` 日志来自这一设置；成功仍须检查进程退出为 0 且输出 `XHIM_FCITX_CONTRACT_OK`，不能只搜索 marker 忽略退出状态。

准备好与最新源码配套的完整模型后，继续运行原有打包测试。它依旧负责真实 Rust FFI、模型、学习和持久化路径：

```bash
CARGO_TARGET_DIR="$PWD/target/codex" cargo xhim package
```

## 真实桌面启动命令（本次未运行）

先按 [FCITX.md](FCITX.md) 安装本分支构建的插件和配套模型，并在桌面上选择行鹤。下列探针连接当前桌面的 Fcitx；使用测试账户或测试桌面验证，输入框仅填合成文字。不要将隔离 contract 测试的环境变量复制到真实桌面。

`gtk.py` 需要系统 Python 的 PyGObject/GTK 3；`qt.py --qt5` 需要 PyQt5，默认需要 PySide6。Wayland Qt 还须安装对应平台插件；GTK/Qt 的 Fcitx 模块也须与实际工具包版本匹配。Electron 命令需要本地 Electron 可执行程序。缺少依赖时保留为未验证，不能把启动失败记为输入法不兼容。

```bash
probe="$PWD/crates/xhim-fcitx/tests/desktop"
run=$(mktemp -d)
printf 'XDG_SESSION_TYPE=%s XDG_CURRENT_DESKTOP=%s\n' \
  "$XDG_SESSION_TYPE" "$XDG_CURRENT_DESKTOP"
fcitx5 --version
pkg-config --modversion Fcitx5Core
fcitx5-remote -n                 # 聚焦目标框时应为 xhim
fcitx5-diagnose > "$run/fcitx-diagnose.txt"
```

### X11 会话，或 Wayland 会话中的 XWayland 窗口

以下命令强制应用使用 X11。若当前会话本身是 Wayland，结果只能记为 **XWayland**，不能记为原生 X11。

```bash
env GDK_BACKEND=x11 GTK_IM_MODULE=fcitx XMODIFIERS=@im=fcitx \
  /usr/bin/python3 "$probe/gtk.py" 2>&1 | tee "$run/gtk-x11.log"
env -u QT_IM_MODULES QT_QPA_PLATFORM=xcb QT_IM_MODULE=fcitx XMODIFIERS=@im=fcitx \
  /usr/bin/python3 "$probe/qt.py" --qt5 2>&1 | tee "$run/qt5-x11.log"
env -u QT_IM_MODULES QT_QPA_PLATFORM=xcb QT_IM_MODULE=fcitx XMODIFIERS=@im=fcitx \
  python3 "$probe/qt.py" 2>&1 | tee "$run/qt6-x11.log"
env GTK_IM_MODULE=fcitx XMODIFIERS=@im=fcitx \
  electron --ozone-platform=x11 --user-data-dir="$run/electron-x11" \
  "$probe/electron.cjs" 2>&1 | tee "$run/electron-x11.log"

# 独立检查 XIM 回退，需当前 locale 支持 UTF-8，且 Fcitx xim frontend 已启用。
env XMODIFIERS=@im=fcitx xterm
# 如有 gtk4-demo，可额外打开 Entry/TextView 页面验证 GTK 4 模块路径。
env GDK_BACKEND=x11 GTK_IM_MODULE=fcitx gtk4-demo
```

用 `xwininfo` 点击目标窗口核对 X11/XWayland；GTK 探针输出 display_type，Qt 探针输出 xcb。XIM、GTK 模块、Qt 模块属于三种不同链路，不能互相替代验收。

### 原生 Wayland：Fcitx 工具包模块路径

这组用于区分“工具包/行鹤问题”和“compositor 协议问题”。窗口是原生 Wayland，但输入法通过 Fcitx 模块通信，候选窗定位仍依赖具体桌面集成。

```bash
env GDK_BACKEND=wayland GTK_IM_MODULE=fcitx \
  /usr/bin/python3 "$probe/gtk.py" 2>&1 | tee "$run/gtk-wayland-module.log"
env -u QT_IM_MODULES QT_QPA_PLATFORM=wayland QT_IM_MODULE=fcitx \
  /usr/bin/python3 "$probe/qt.py" --qt5 2>&1 | tee "$run/qt5-wayland-module.log"
env -u QT_IM_MODULES QT_QPA_PLATFORM=wayland QT_IM_MODULE=fcitx \
  python3 "$probe/qt.py" 2>&1 | tee "$run/qt6-wayland-module.log"
```

### 原生 Wayland：compositor 的 text-input 路径

GTK 3/4 常用 text-input-v3；Qt 5 通常只有 KWin 的 v2 路径，Qt >= 6.8.2 的 v3 路径另行验证。GNOME、KWin、Sway 不能合并为一个“Wayland 已通过”。KWin 需要从系统设置的“虚拟键盘”启动 Fcitx；GNOME 的 text-input 链路需要 Fcitx ibus frontend；Sway 的候选弹窗能力取决于 compositor 版本与 input-method-v2 支持。不要为这组测试随意 `fcitx5 -r`，以免丢掉 compositor 提供的连接。

```bash
# 显式使用 GTK 内置 Wayland IM，避免落到 GTK Fcitx 模块。
env GDK_BACKEND=wayland GTK_IM_MODULE=wayland WAYLAND_DEBUG=client \
  /usr/bin/python3 "$probe/gtk.py" 2>&1 | tee "$run/gtk-wayland-native.log"
env GDK_BACKEND=wayland GTK_IM_MODULE=wayland gtk4-demo

# 由 Qt/桌面选择本地协议；从日志核对实际绑定 v2/v3。
env -u QT_IM_MODULE -u QT_IM_MODULES QT_QPA_PLATFORM=wayland WAYLAND_DEBUG=client \
  python3 "$probe/qt.py" 2>&1 | tee "$run/qt6-wayland-native.log"
# Qt 5 仅在支持其协议的 compositor 上验证，例如 KWin。
env -u QT_IM_MODULE -u QT_IM_MODULES QT_QPA_PLATFORM=wayland WAYLAND_DEBUG=client \
  /usr/bin/python3 "$probe/qt.py" --qt5 2>&1 | tee "$run/qt5-wayland-native.log"

# Chromium/Electron 的开关支持取决于内置 Chromium 版本；必须检查实际协议日志。
env -u GTK_IM_MODULE WAYLAND_DEBUG=client \
  electron --ozone-platform=wayland --enable-wayland-ime --wayland-text-input-version=3 \
  --user-data-dir="$run/electron-wayland-v3" "$probe/electron.cjs" \
  2>&1 | tee "$run/electron-wayland-v3.log"
# 如目标 compositor/运行时支持 v1，使用独立目录对照，不能同时混用两条路径。
env -u GTK_IM_MODULE WAYLAND_DEBUG=client \
  electron --ozone-platform=wayland --enable-wayland-ime --wayland-text-input-version=1 \
  --user-data-dir="$run/electron-wayland-v1" "$probe/electron.cjs" \
  2>&1 | tee "$run/electron-wayland-v1.log"

rg 'zwp_text_input|zwp_input_method|preedit_string|commit_string|cursor_rectangle' \
  "$run"/*native.log "$run"/electron-wayland-*.log
```

Electron 的环境/版本由探针输出；原生 Wayland 下应观察到 text-input 请求，不能仅凭接受了命令行开关就判定成功。D-Bus 工具包模块路径可以另开终端观察信号：

```bash
dbus-monitor --session "type='signal',interface='org.fcitx.Fcitx.InputContext1'"
```

只在合成测试窗口中采集；该监视器和 WAYLAND_DEBUG 可能包含输入文字。协议日志不直接证明候选窗像素位置正确，仍须目测。

### 每条链路的针对性验收

| 场景 | 操作和验收标准 |
| --- | --- |
| 多字节前缀后的移动 | 输入 `xkhe`，在候选中选前缀“行”（不依赖排名），保持 `行he` 未提交；←/→、Home/End 后继续输入/删除，检查无乱码、无偏移和重复文本；Esc 退出 |
| 正向/反向选区 | 新组合分别执行 Home→Shift+Right 与 End→Shift+Left，输入 ASCII 字母替换；按 Enter 原样提交，检查被替换的原始键正确。高亮和光标位置也单独记录，不能只看最终文本 |
| Unicode surrounding | 按探针的 Seed 按钮，把 caret 放在“后文”前；输入、取消和提交一段组合，检查 emoji/扩展汉字/附加符及后文保持完整，再选中“后文”并重复。记录事件单位，不要求特定候选名次 |
| 真正的清空通知 | 分别 Esc、移出焦点、切输入法；观察 Entry、TextView、QLineEdit、QPlainTextEdit、textarea、contenteditable 无残留预编辑。Qt/DOM 日志应出现相应组合结束或空预编辑，不能有重复提交 |
| 点击预编辑 | 点击组合内部，记录是否产生 InvokeAction/reset；当前实现会取消组合，是已知限制，不算鼠标移动成功 |
| 行内开关 | 在 Fcitx 配置或托盘中切换“显示预编辑文本”能力，保持未完成组合，检查行内/面板即时迁移，不能同时存在两份，也不能遗留旧文本 |
| 定位而非字符索引 | 同一组合下移动窗口、滚动、换行，再跨不同缩放比例的屏幕移动；检查候选窗跟随 caret。记录桌面、缩放、前端与协议，像素偏移不能用字节换算解释 |
| 密码/焦点/快捷键 | 组合后点击密码框（仅合成测试密码）、切回普通框；无预编辑/候选残留；Ctrl+V、Alt+Tab 等应用行为没有额外重复键。探针不记录密码内容 |

GTK 的 preedit-changed 只提供文字，探针不虚构它的 caret 数值；Qt 日志记录 UTF-16 属性，DOM selectionStart/End 也是 UTF-16。contenteditable 的 anchorOffset/focusOffset 是节点内位置，多节点场景不可当作全文位置。探针记录、目测渲染和协议日志三者应分别保存。

## 本次实际验证记录

| 项目 | 状态 |
| --- | --- |
| Rust 新增 Display 用例 | 1 passed；不加载导出模型 |
| C++ contract，Ubuntu Noble Fcitx 5.1.7-1build3 开发包/运行库 | 4 组通过；退出 0、输出 marker |
| C++ contract，Debian Trixie Fcitx 5.1.12-2 开发包/运行库 | 4 组通过；退出 0、输出 marker |
| 修改前回归 | 原 addon.cpp 在 capabilityRouting 打开 Preedit 后无回调的断言失败；修改后通过 |
| ASan + UBSan，Fcitx 5.1.12 | 4 组通过，退出 0；执行器的 ptrace 限制导致默认 LeakSanitizer 无法运行，复验设置 `ASAN_OPTIONS=detect_leaks=0`；未验证内存泄漏 |
| `cargo build -p xhim-fcitx` | 通过，调试构建，使用 Fcitx 5.1.12 开发包 |
| `cargo clippy`，两个受影响 crate / all-targets / `-D warnings` | 通过 |
| `cargo fmt --all --check`、`git diff --check`、shell 语法 | 通过 |
| 提交前 `cargo xhim check` | 工具编译通过；随后在读取缺失的 `model/lm.int8.safetensors` 时退出 1，未进入完整测试与模型评测 |
| 增强后的原 `tests.cpp` | C++20 / `-Wall -Wextra -Werror` 编译通过；未执行原打包测试 |
| 桌面探针 | Python/JavaScript 语法检查；GTK 3 的 Entry/TextView preedit-changed 信号存在性已核对；Qt 5.15.15 offscreen 启动退出检查通过，没有进行真实桌面输入 |
| GTK 3/4、Qt 5/6、Electron 的 X11/XWayland/原生 Wayland | 全部待上述实机矩阵验证；未声称兼容性通过 |
| Windows TSF 实机 | 未执行；本次验证公共 UTF-16 转换及静态调用路径 |

当前克隆没有 `model/lm.int8.safetensors`、`lexicon.json`、`rank.json`，所以没有执行依赖模型的现有全套测试、安装包验收或桌面行鹤加载。未训练替代模型、下载不匹配的模型或据此报告任何排序结果。

## 复核依据

- [Fcitx 5.1.7 Text 字节光标契约](https://github.com/fcitx/fcitx5/blob/5.1.7/src/lib/fcitx/text.h)
- [Fcitx SurroundingText 验证与字符计数](https://github.com/fcitx/fcitx5/blob/5.1.7/src/lib/fcitx/surroundingtext.cpp)
- [Fcitx 默认 InvokeAction 行为](https://github.com/fcitx/fcitx5/blob/5.1.7/src/lib/fcitx/inputmethodengine.cpp)
- [XIM 光标转换](https://github.com/fcitx/fcitx5/blob/5.1.7/src/frontend/xim/xim.cpp)
- [Wayland input-method-v2 的预编辑映射](https://github.com/fcitx/fcitx5/blob/5.1.7/src/frontend/waylandim/waylandimserverv2.cpp)
- [GTK 3 模块，审查时的源码快照](https://github.com/fcitx/fcitx5-gtk/blob/078d30fd7949b0e2f48e1187e9dea51711c8d4fb/gtk3/fcitximcontext.cpp)；同仓库 GTK 4 使用相同单位转换
- [Qt 模块，审查时的源码快照](https://github.com/fcitx/fcitx5-qt/blob/06e4aba65412909524b97ec2c16a7d0d5214e5fa/qt5/platforminputcontext/qfcitxplatforminputcontext.cpp)；Qt 6 复用该实现
- [Fcitx 官方 Wayland 配置说明](https://fcitx-im.org/wiki/Using_Fcitx_5_on_Wayland)，按具体桌面和版本选择链路，Chromium/Electron 章节自身也提示版本差异
- [Wayland text-input-v3 协议源码](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/unstable/text-input/text-input-unstable-v3.xml)
