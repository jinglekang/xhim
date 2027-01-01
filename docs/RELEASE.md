# GitHub 发布

从 [GitHub Releases](https://github.com/jinglekang/xhim/releases) 查已有版本，从 [Release 工作流](../.github/workflows/release.yml) 查构建入口。发布前先核对远端标签、工作流运行和附件。中途接手时从第一个未完成的步骤继续。

## 版本与模型

用 `cargo xhim baseline` 查看已归档的正式版本、模型指纹和命中率。查任一发布版的配套权重时，读取该程序标签内的 `model/manifest.json`，例如 `git show v0.2.3:model/manifest.json`。

- 程序版本取自 [Cargo.toml](../Cargo.toml) 的 `[workspace.package].version`。用 `cargo pkgid --locked -p xhim-engine` 核对。程序标签为 `v<版本>`，Release 标题为 `XHIM v<版本>`。
- [TSF DLL](../crates/xhim-tsf/Cargo.toml) 单独计版本，x64 和 x86 共用同一个 DLL 版本号。仅进程内服务或资源变化时递增。后台引擎、模型、测试或文档变化沿用原 DLL 版本。
- Git 只跟踪模型清单和署名许可。模型在本地训练、验收，GitHub 构建时下载并校验。个人词库、语料、训练检查点、部署权重和安装包均不提交。

同一轮本地测试重复打包时，沿用当前程序和 DLL 版本，覆盖同名测试包。已安装同版本 MSI 时，先卸载再安装新包。正式发布时再按上述规则核对版本。

## 发布前检查

1. 核对 `git status -sb`、`git ls-remote --heads --tags origin` 和已有 Release，确认本次要发布的改动、`main` 基点和目标版本。单独提交或推送 `main` 不会触发发布。只有明确要求发版时才推送程序标签。
2. 更新工作区版本和 `Cargo.lock` 中继承该版本的工作区包，核对锁文件差异。运行 `cargo xhim model-manifest`，核对[模型清单](../model/manifest.json)中的模型标签、三个部署文件名和 SHA-256。涉及训练材料或使用方式变化时同步更新[来源与署名](SOURCES.md)及随包许可。
3. 在仓库根目录使用配套模型运行完整检查。测试使用隔离的个人数据目录。算法和模型变更按[评测说明](BENCHMARKS.md)与上一个正式发布版分组对比，保留其基线供此次验收。复核本次涉及的专项中仍未首选的样例，区分同音歧义和误纠。用户已确认的预期用自动化断言保护，涉及调频时同时验证重新打开词库后的实际候选顺序。打包或命名改动要在提交前验证最终文件名与工作流一致。

```powershell
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target/codex'
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --target-dir target/codex -- -D warnings
cargo xhim check --strict
cargo xhim package
```

## 提交前归档基线

1. 只在准备正式发版时归档。先确认上一步严格检查使用的是上一个正式版的基线。运行 `cargo xhim baseline --export`，在 `data/reports/baseline.jsonl` 生成完整档案。导出会检查开发集、独立集和五项专项报告的模型与解码指纹，拒绝缺失的报告和重复或倒退的版本。
2. 核对新记录的版本、模型、解码器、样本指纹和验收结果。更新[基线档案](baseline.jsonl)和[评测对照表](BENCHMARKS.md)。对照表的二级标题写明两版标签，例如 `## v0.3.0 与 v0.2.3 对比`。保留历史基线。档案差异应为新增一行、删除零行。

```powershell
Copy-Item -LiteralPath data/reports/baseline.jsonl -Destination docs/baseline.jsonl
cargo test --locked --target-dir target/codex -p xhim-tools baseline
cargo xhim baseline
git diff HEAD --numstat -- docs/baseline.jsonl
```

3. 将基线和对照表与源码、清单、版本、测试及其余文档放在**同一条发布提交**。逐项核对暂存内容、未暂存差异和未跟踪文件。提交后确认 `git status --porcelain` 无输出，后续步骤均使用该提交。

```powershell
git add -- docs/baseline.jsonl docs/BENCHMARKS.md
git diff --cached --check
git diff --cached --stat
git status -sb
```

## 发布或复用模型

三个文件摘要均与现有预发布版本一致时复用该模型标签，直接做干净源码验证。任一文件变化都要发布新的模型预发布版本。

1. 取验收报告或测试台显示的 12 位模型指纹，使用 `model-<指纹>` 标签及 `XHIM Model <指纹>` 标题。单个文件摘要与模型指纹用途不同。
2. 用已验收的提交创建并推送模型标签，创建 GitHub Release 草稿。上传 `lm.int8.safetensors`、`lexicon.bin`、`rank.json` 和 `model/` 下所有 `*-LICENSE.txt`。说明用英文写明模型指纹、总字节数、三项 SHA-256、`cargo xhim fetch-model` 以及该模型标签下 `docs/SOURCES.md` 的链接。
3. 核对附件名、大小和摘要，作为 **Pre-release** 发布，不设为 Latest。历史模型和附件保留，供旧标签复现构建。
4. 从该提交导出全新源码副本，确认 `model/` 仅有清单和许可。在副本中运行 `cargo xhim fetch-model` 和 `cargo xhim replay`。下载校验或回放失败时先修复问题，暂缓推送程序标签。

## 发布程序

在原仓库核对 `HEAD`、`main` 与已验收提交一致。推送 `main` 及对应的附注标签。以下 PowerShell 命令从 Cargo 读取版本。

```powershell
$version = (cargo pkgid --locked -p xhim-engine).Split('#')[-1]
git tag -a "v$version" -m "XHIM v$version" HEAD
git push --atomic origin main "refs/tags/v$version"
```

[Release](https://github.com/jinglekang/xhim/actions/workflows/release.yml) 只响应 `v*` 标签。`Verify release` 核对程序标签、Cargo 版本、基线末条记录、模型清单和评测对照表标题。已有同名正式版时保留原附件，跳过构建和发布。首次发布时，三个平台各自验证模型、运行测试和逐键回放，再构建安装包。工作流名称、任务、步骤和 GitHub 发布说明使用英文。

同一任务中的工具、测试和打包统一使用 Cargo 的 `release` 配置和同一个目标目录，复用目标架构、编译选项及依赖特性相同的构建结果。[GitHub 缓存按分支和标签隔离](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching#restrictions-for-accessing-a-cache)，不同版本标签各自从干净环境构建。

Windows 任务通过 `rustup target add i686-pc-windows-msvc` 增加 x86 目标，两个架构都静态链接 CRT。后台和设置程序一起编译，分别生成两个可执行文件。两份 TSF DLL 都构建完成后，再嵌入安装程序并校验内容。一个 x64 MSI 同时包含两种架构的 TSF DLL。打包后验证双目录安装与回滚，并在隔离桌面运行两种架构的 TSF 测试。64 位测试使用进程内后台。两个 32 位测试进程都通过 `XHIM_TEST_ENGINE_X64` 指向随包构建的 64 位后台，在临时目录运行独立副本。第一个进程按当前输入语言临时注册服务，检查激活、组合输入、后台重连和候选窗。第二个进程直连后台，检查上屏和数字选词。运行器无需预装中文输入法。

Ubuntu 24.04 构建的包供 24.04 和 26.04 使用。Arch Linux 在 Arch 容器中构建。两个 Linux 任务还会安装、检查并卸载原生包。

|发布附件|约定文件名|
|---|---|
|Windows x64|`xhim-<版本>-windows-x64.msi`|
|Ubuntu x86_64|`xhim-<版本>-fcitx5-ubuntu-x86_64.deb`|
|Arch Linux x86_64|`xhim-<版本>-fcitx5-arch-x86_64.pkg.tar.zst`|
|以上三个文件的 SHA-256|`SHA256SUMS`|

包名中的版本不带 `v`。Linux 包管理器内的名称为 `fcitx5-xhim`，下载文件沿用上表命名。三份安装包均包含离线模型，测试台单独构建。Windows 包当前未签名，校验和只用于验证文件完整性。

## 验收与失败处理

- 跟踪与程序标签及提交 SHA 匹配的运行，确认三个 Build 和 Publish 均成功。核对同名 Release 为正式版、Latest 指向该版本、四个附件齐全且 `SHA256SUMS` 与三个实际文件相符。GitHub 自动生成的两份源码归档不计入附件数。确认远端 `main` 与程序标签指向同一发布提交，`git status --porcelain` 无输出。发布后只做核验，不再修改基线或文档。
- 网络或运行环境临时失败时，先查失败步骤，再重跑同一提交的失败任务。若已有发布记录，先核对标签指向、附件和校验和，避免重复创建。
- 构建失败且程序尚未发布时，先在失败平台复现并验证修复。重新验收前，核对并移除档案中本次待发布的末行，保留截至上一正式版的记录。重跑完整检查并重新归档，避免与本次结果自身比较。用 `git commit --amend --no-edit` 合入原发布提交。沿用原版本，重建程序附注标签。核对远端 `main` 和标签仍指向失败构建对应的原提交和标签对象，使用显式 `--force-with-lease` 和 `--atomic` 一起推送。远端有其他变更时先核对差异。已发布且内容未变的模型保留原标签。
- 需要修改已公开的程序或模型时，默认使用新版本或新模型指纹。未经明确授权不移动已发布标签、不覆盖历史附件、不删除旧版本。获准只改发布资料时，先核对差异不影响模型或安装包，再同步更新分支和程序标签。确认版本标签对应的工作流通过发布核对并跳过构建，核验已有正式版的附件 ID 和摘要均未改变。
