# GitHub 发布

从 [GitHub Releases](https://github.com/jinglekang/xhim/releases) 查已有版本，从 [Release 工作流](../.github/workflows/release.yml) 查构建入口。发布前先核对远端标签、工作流运行和附件。中途接手时从第一个未完成的步骤继续。

## 版本与模型

|程序标签|模型标签|Linux 安装包|
|---|---|---|
|[v0.2.3](https://github.com/jinglekang/xhim/releases/tag/v0.2.3)|[model-035f1a4a0c15](https://github.com/jinglekang/xhim/releases/tag/model-035f1a4a0c15)|Ubuntu DEB、Arch Linux 原生包|
|[v0.2.2](https://github.com/jinglekang/xhim/releases/tag/v0.2.2)|[model-5739047fd91c](https://github.com/jinglekang/xhim/releases/tag/model-5739047fd91c)|Ubuntu DEB、Arch Linux 原生包|
|[v0.2.1](https://github.com/jinglekang/xhim/releases/tag/v0.2.1)|[model-5739047fd91c](https://github.com/jinglekang/xhim/releases/tag/model-5739047fd91c)|Ubuntu DEB、Arch Linux 原生包|
|[v0.2.0](https://github.com/jinglekang/xhim/releases/tag/v0.2.0)|[model-5739047fd91c](https://github.com/jinglekang/xhim/releases/tag/model-5739047fd91c)|Ubuntu DEB、Arch Linux 原生包|
|[v0.1.9](https://github.com/jinglekang/xhim/releases/tag/v0.1.9)|[model-5739047fd91c](https://github.com/jinglekang/xhim/releases/tag/model-5739047fd91c)|Ubuntu DEB、Arch Linux 原生包|
|[v0.1.8](https://github.com/jinglekang/xhim/releases/tag/v0.1.8)|[model-52b3127cbbbc](https://github.com/jinglekang/xhim/releases/tag/model-52b3127cbbbc)|Ubuntu DEB、Arch Linux 原生包|
|[v0.1.7](https://github.com/jinglekang/xhim/releases/tag/v0.1.7)|[model-52b3127cbbbc](https://github.com/jinglekang/xhim/releases/tag/model-52b3127cbbbc)|Ubuntu DEB、Arch Linux 原生包|
|[v0.1.6](https://github.com/jinglekang/xhim/releases/tag/v0.1.6)|[model-83ba407f90ef](https://github.com/jinglekang/xhim/releases/tag/model-83ba407f90ef)|Ubuntu DEB、Arch Linux 原生包|
|[v0.1.5](https://github.com/jinglekang/xhim/releases/tag/v0.1.5)|[model-4a2c810145a9](https://github.com/jinglekang/xhim/releases/tag/model-4a2c810145a9)|Ubuntu DEB、Arch Linux 原生包|
|[v0.1.4](https://github.com/jinglekang/xhim/releases/tag/v0.1.4)|[model-4a2c810145a9](https://github.com/jinglekang/xhim/releases/tag/model-4a2c810145a9)|手动解压的归档|

- 程序版本取自 [Cargo.toml](../Cargo.toml) 的 `[workspace.package].version`。用 `cargo pkgid --locked -p xhim-engine` 核对。程序标签为 `v<版本>`，Release 标题为 `XHIM v<版本>`。
- [TSF DLL](../crates/xhim-tsf/Cargo.toml) 单独计版本，x64 和 x86 共用同一个 DLL 版本号。仅进程内服务或资源变化时递增。后台引擎、模型、测试或文档变化沿用原 DLL 版本。
- 每个程序标签内的 [model/manifest.json](../model/manifest.json) 确定配套模型。可用 `git show v0.1.7:model/manifest.json` 查历史版本。新程序可复用旧模型。0.1.7 的读音关联数据和口语排序、0.1.9 的二字短回复评分各需要配套新模型。
- Git 只跟踪模型清单和署名许可。模型在本地训练、验收，GitHub 构建时下载并校验。个人词库、语料、训练检查点、部署权重和安装包均不提交。

同一轮本地测试重复打包时，沿用当前程序和 DLL 版本，覆盖同名测试包。已安装同版本 MSI 时，先卸载再安装新包。正式发布时再按上述规则核对版本。

## 发布前检查

1. 核对 `git status -sb`、`git ls-remote --heads --tags origin` 和已有 Release，确认本次要发布的改动、`main` 基点和目标版本。单独提交或推送 `main` 不会触发发布。只有明确要求发版时才推送程序标签。
2. 更新工作区版本和 `Cargo.lock` 中继承该版本的工作区包，核对锁文件差异。核对模型指纹、三项文件摘要和上表。涉及训练材料或使用方式变化时同步更新[来源与署名](SOURCES.md)及随包许可。
3. 在仓库根目录使用配套模型运行完整检查。测试使用隔离的个人数据目录。算法和模型变更按[评测说明](BENCHMARKS.md)记录各组结果，保留固定基线。复核本次涉及的专项中仍未首选的样例，区分同音歧义和误纠。用户已确认的预期用自动化断言保护，涉及调频时同时验证重新打开词库后的实际候选顺序。打包或命名改动要在提交前验证最终文件名与工作流一致。

```powershell
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target/codex'
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --target-dir target/codex -- -D warnings
cargo xhim check --strict
cargo xhim package
git diff --cached --check
git diff --cached --stat
```

4. 逐项核对暂存内容和未暂存差异。检查全部通过后，把本次源码、清单、版本、测试和文档一起提交。后续步骤均使用同一个已验收的提交。

## 发布或复用模型

三个文件摘要均与现有预发布版本一致时复用该模型标签，直接做干净源码验证。任一文件变化都要发布新的模型预发布版本。

1. 取验收报告或测试台显示的 12 位模型指纹，使用 `model-<指纹>` 标签及 `XHIM Model <指纹>` 标题。计算下列三个部署文件各自的 SHA-256，写入模型清单。单个文件摘要与模型指纹用途不同。
2. 用已验收的提交创建并推送模型标签，创建 GitHub Release 草稿。上传 `lm.int8.safetensors`、`lexicon.json`、`rank.json` 和 `model/` 下所有 `*-LICENSE.txt`。说明用英文写明模型指纹、总字节数、三项 SHA-256、`cargo xhim fetch-model` 以及该模型标签下 `docs/SOURCES.md` 的链接。
3. 核对附件名、大小和摘要，作为 **Pre-release** 发布，不设为 Latest。历史模型和附件保留，供旧标签复现构建。
4. 从该提交导出全新源码副本，确认 `model/` 仅有清单和许可。在副本中运行 `cargo xhim fetch-model` 和 `cargo xhim replay`。下载校验或回放失败时先修复问题，暂缓推送程序标签。

## 发布程序

在原仓库核对 `HEAD`、`main` 与已验收提交一致。推送 `main` 及对应的附注标签。以下 PowerShell 命令从 Cargo 读取版本。

```powershell
$version = (cargo pkgid --locked -p xhim-engine).Split('#')[-1]
git tag -a "v$version" -m "XHIM v$version" HEAD
git push --atomic origin main "refs/tags/v$version"
```

[Release](https://github.com/jinglekang/xhim/actions/workflows/release.yml) 只响应 `v*` 标签。工作流名称、任务、步骤和 GitHub 发布说明使用英文。三个平台各自验证模型、运行测试和逐键回放，再构建安装包。

同一任务中的工具、测试和打包统一使用 Cargo 的 `release` 配置和同一个目标目录，复用目标架构、编译选项及依赖特性相同的构建结果。[GitHub 缓存按分支和标签隔离](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching#restrictions-for-accessing-a-cache)，不同版本标签各自从干净环境构建。

Windows 任务通过 `rustup target add i686-pc-windows-msvc` 增加 x86 目标，两个架构都静态链接 CRT。后台和设置程序一起编译，分别生成两个可执行文件。两份 TSF DLL 都构建完成后，再嵌入安装程序并校验内容。一个 x64 MSI 同时包含两种架构的 TSF DLL。打包后验证双目录安装与回滚。32 位 TSF 在两个独立的测试进程中验证。前者用测试线程的当前输入语言临时注册服务并检查前台激活，后者直连随包的 64 位后台，验证组合输入、上屏和数字选词。两项均不要求运行器预装中文输入法。

Ubuntu 24.04 构建的包供 24.04 和 26.04 使用。Arch Linux 在 Arch 容器中构建。两个 Linux 任务还会安装、检查并卸载原生包。

|发布附件|约定文件名|
|---|---|
|Windows x64|`xhim-<版本>-windows-x64.msi`|
|Ubuntu x86_64|`xhim-<版本>-fcitx5-ubuntu-x86_64.deb`|
|Arch Linux x86_64|`xhim-<版本>-fcitx5-arch-x86_64.pkg.tar.zst`|
|以上三个文件的 SHA-256|`SHA256SUMS`|

包名中的版本不带 `v`。Linux 包管理器内的名称为 `fcitx5-xhim`，下载文件沿用上表命名。三份安装包均包含离线模型，测试台单独构建。Windows 包当前未签名，校验和只用于验证文件完整性。

## 验收与失败处理

- 跟踪与程序标签及提交 SHA 匹配的运行，确认三个 Build 和 Publish 均成功。核对同名 Release 为正式版、Latest 指向该版本、四个附件齐全且 `SHA256SUMS` 与三个实际文件相符。GitHub 自动生成的两份源码归档不计入附件数。
- 网络或运行环境临时失败时，先查失败步骤，再重跑同一提交的失败任务。若已有发布记录，先核对标签指向、附件和校验和，避免重复创建。
- 构建失败且程序尚未发布时，先在失败平台复现并验证修复，完成全套检查后用 `git commit --amend --no-edit` 合入原发布提交。沿用原版本，重建程序附注标签。核对远端 `main` 和标签仍指向失败构建对应的原提交和标签对象，使用显式 `--force-with-lease` 和 `--atomic` 一起推送。远端有其他变更时先核对差异。已发布且内容未变的模型保留原标签。
- 需要修改已公开的程序或模型时，默认使用新版本或新模型指纹。未经明确授权不移动已发布标签、不覆盖历史附件、不删除旧版本。
