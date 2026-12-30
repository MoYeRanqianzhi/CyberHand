"""Build GitHub release notes from published ancestors and the staged downloads."""
from pathlib import Path
import re
import subprocess
import sys


def git(*args):
    return subprocess.check_output(["git", *args], encoding="utf-8")


def previous_release(tag, published):
    # A failed build leaves a tag but no release. Walk reachable tags in
    # ancestry order so retries, backports and unpublished tags cannot hide
    # changes.
    history = git("log", "--topo-order", "--simplify-by-decoration", "--decorate=short",
                  "--decorate-refs=refs/tags", "--format=%D", f"refs/tags/{tag}")
    for name in re.findall(r"tag: (v[0-9]+\.[0-9]+\.[0-9]+(?:-(?:alpha|beta|rc)\.[0-9]+)?)(?=,|$)",
                           history, re.MULTILINE):
        if name != tag and name in published:
            return name
    return None


def plain(text):
    # A contributor controls the subject. Escape Markdown and mentions so a
    # title cannot insert an image, a misleading download link or a ping.
    return re.sub(r"([\\`*_{}\[\]()<>#+.!|~&@])", r"\\\1", text)


def changes(repo, tag, published):
    base = previous_release(tag, published)
    span = f"refs/tags/{base}..refs/tags/{tag}" if base else f"refs/tags/{tag}"
    link = f"{repo}/compare/{base}...{tag}" if base else f"{repo}/commits/{tag}"
    # Only the annotated tag body is maintainer-written Markdown. A lightweight
    # tag points directly at a commit, whose body must never become the intro.
    kind, _, intro = git("tag", "--list", tag, "--format=%(objecttype)%0a%(contents:body)").partition("\n")
    intro = intro.strip() if kind == "tag" else ""

    # Include direct pushes and the individual commits behind a merge once.
    # Bound both dimensions to keep the download guide visible on large releases.
    groups = {"新增功能": [], "问题修复": [], "性能改进": [], "其他更新": []}
    commits = git("log", "--no-merges", "-z", "--format=%H%x09%s", span)
    for record in commits.rstrip("\0").split("\0"):
        if not record:
            continue
        sha, _, subject = record.partition("\t")
        if subject.startswith("chore(release): prepare v"):
            continue
        match = re.fullmatch(r"([a-z]+)(?:\(([^)]+)\))?!?: (.+)", subject)
        prefix, scope, title = match.groups() if match else ("", None, subject)
        category = {"feat": "新增功能", "fix": "问题修复", "perf": "性能改进"}.get(prefix, "其他更新")
        label = f"**{plain(scope[:48])}** " if scope else ""
        text = title if len(title) <= 180 else title[:179] + "…"
        groups[category].append(f"- {label}{plain(text)} [`{sha[:7]}`]({repo}/commit/{sha})")

    count = sum(map(len, groups.values()))
    lines = ["## 本版更新", ""]
    if intro:
        lines.extend([intro, ""])
    if count and intro:
        lines.extend(["<details>", "<summary>查看提交明细</summary>", ""])
    for category, entries in groups.items():
        if entries:
            lines.extend([f"### {category}", "", *entries[:8], ""])
            if len(entries) > 8:
                lines.extend([f"另有 {len(entries) - 8} 项，见完整变更记录。", ""])
    if count and intro:
        lines.extend(["</details>", ""])
    lines.append(f"[完整变更记录]({link})")
    return "\n".join(lines)


def downloads(repo, tag, manifest):
    # Keep old release pages pinned to their own files. Check links against
    # the same manifest the installers verify before either registry publishes.
    files = {line.split(maxsplit=1)[1] for line in manifest.splitlines()}
    root = f"{repo}/releases/download/{tag}"

    def asset(name, label=None):
        if name != "SHA256SUMS" and name not in files:
            raise SystemExit(f"Missing release asset: {name}")
        return f"[{label or name}]({root}/{name})"

    rows = []
    for system, platform, ext in (("Windows x64", "windows", ".exe"), ("Linux x64（glibc）", "linux", "")):
        for component, program in (("CLI", "cyberhand"), ("Harness", "cyberhand-harness")):
            links = [asset(f"{program}-{platform}-x64{suffix}{ext}", level)
                     for level, suffix in (("v1", ""), ("v2", "-v2"), ("v3", "-v3"), ("v4", "-v4"))]
            rows.append("| " + " | ".join([system, component, *links]) + " |")

    # The publisher replaces one marked row only after that architecture's
    # two binaries and checksum file are uploaded. A pending build must not
    # advertise broken links, even when the other Mac is already available.
    return f"""## 下载与安装

- **桌面浮窗 Harness**　下载 `cyberhand-harness`，用文字、语音和附件向 Agent 下达任务。
- **命令行 CLI**　下载 `cyberhand`，在终端或其他 Agent 中直接操作电脑，或用 `exec` 委托模型完成任务。

两个程序均可独立运行。只想用浮窗时，单独下载 Harness 即可。

### 用脚本自动选择平台和架构

下载对应脚本，核对 {asset("SHA256SUMS")} 后在下载目录运行。`both` 同时安装两个程序，也可改为 `cli` 或 `harness`。

| 系统 | 安装脚本 | 安装本版 |
| --- | --- | --- |
| Windows x64 | {asset("install.ps1")} | `.\\install.ps1 both -Version {tag}` |
| Linux x64（glibc） | {asset("install.sh")} | `sh install.sh both --version {tag}` |
| macOS 14+ | {asset("install.sh")} | `sh install.sh both --version {tag}` |

### 手动下载二进制文件

macOS 按处理器分别补发，无需运行 CPU 检测器。对应行出现下载链接后即可使用本版安装脚本。手动下载时请核对同一行的校验清单。

| macOS 14+ | CLI | Harness | 校验清单 |
| --- | --- | --- | --- |
| Apple Silicon | 待补发 <!-- cyberhand-macos-arm64 --> | — | — |
| Intel | 待补发 <!-- cyberhand-macos-x64 --> | — | — |

Windows 和 Linux 不确定选哪档时下载 **v1**，文件名没有档位后缀。也可运行 CPU 检测器（{asset("cyberhand-cpu-windows-x64.exe", "Windows")} / {asset("cyberhand-cpu-linux-x64", "Linux")}），按输出选择对应列。检测器只用于选档，运行程序时无需保留。

| 系统 | 程序 | 基础版 | v2 | v3 | v4 |
| --- | --- | --- | --- | --- | --- |
{chr(10).join(rows)}

Windows 和 Linux 下载后请核对 {asset("SHA256SUMS")}。手动安装时将程序改名为 `cyberhand` 或 `cyberhand-harness`，Windows 保留 `.exe`，macOS 和 Linux 用 `chmod +x` 添加执行权限。{asset("CyberHand.ico")} 供 Windows 快捷方式使用。

[安装与升级]({repo}/blob/{tag}/README.md#安装与试用)　[CPU 档位说明]({repo}/blob/{tag}/README.md#x86-64-指令集)　{asset("LICENSE.txt", "许可与第三方声明")}"""


if __name__ == "__main__":
    tag, repository, sums = sys.argv[1:]
    repo = f"https://github.com/{repository}"
    print(changes(repo, tag, set(sys.stdin.read().splitlines())))
    print()
    print(downloads(repo, tag, Path(sums).read_text(encoding="utf-8")))
