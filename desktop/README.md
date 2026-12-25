# PADA 桌面应用（Tauri 2 — Windows / Linux / macOS）

`desktop/` 是 PADA 的原生桌面端壳工程，基于 **Tauri 2**，直接以进程内库依赖的方式链接根仓库的 `pada` 核心引擎，并 100% 复用 `web/` 前端资产。

- **与 CLI 依赖隔离**：根仓库 `cargo build` / `cargo test` / `cargo install --path .` 不会拉取任何 GTK / WebKit2GTK / Tauri 依赖。
- **数据互通**：默认与 CLI 共享 `~/.pada`（Windows 为 `%USERPROFILE%\.pada`，均支持 `PADA_HOME` 覆盖），学习画像、错题本、模型配置与离线知识库三端完全互通。
- **桌面专属增强**：
  - 系统原生文件/文件夹选择对话框与窗口文件拖放（自动识别题目 `.md`/`.txt`、测试 `.json`、单文件源码或项目目录）；
  - 外部编辑器保存代码后自动弹出“检测到代码已保存修改 · 重新诊断”提醒条（不自动修改学生源码）；
  - 官方知识库外链自动调用系统默认浏览器打开，主窗口不跳离；
  - 关闭窗口时自动取消所有运行中的编译/测试/模型任务并回收全部子进程（Linux 进程组 / macOS 进程组 / Windows Job Object，且 Windows 无闪框控制台）。

## 各系统本地开发与打包

先安装 Tauri CLI v2（只需一次）：

```bash
cargo install tauri-cli --version "^2" --locked
```

### Linux（Ubuntu / Debian）

```bash
sudo apt-get update
sudo apt-get install -y libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libssl-dev pkg-config

cd desktop/src-tauri
cargo tauri dev      # 开发启动
cargo tauri build    # 产出 .deb 与 .AppImage
```

### macOS

需先安装 Xcode Command Line Tools（`xcode-select --install`）：

```bash
cd desktop/src-tauri
cargo tauri dev      # 开发启动
cargo tauri build    # 产出 .app 与 .dmg
```

### Windows

需安装 Visual Studio Build Tools（Desktop development with C++）与 WebView2（Windows 10/11 默认内置）；若诊断 C/C++ 作业，推荐额外安装 LLVM Clang 或 MSYS2 MinGW-w64 GCC + CMake。

```powershell
cd desktop\src-tauri
cargo tauri dev      # 开发启动
cargo tauri build    # 产出 .msi 与 NSIS .exe 安装包
```

## 三端自动化打包（CI）

仓库已提供 [desktop-release.yml](../../.github/workflows/desktop-release.yml)，在 GitHub Actions 中自动完成：
1. `ubuntu-latest`、`macos-latest`、`windows-latest` 核心测试验证；
2. Linux（`.deb`/`.AppImage`）、macOS（`.dmg`）、Windows（`.msi`/`.exe`）三端安装包构建与产物归档。
