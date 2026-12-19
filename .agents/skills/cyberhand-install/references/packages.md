# npm, Cargo and source builds

Use only the requested method. For registry installs, replace `VERSION` with a verified executable release number without the leading `v`. Use a common version when installing both components.

## npm

Check `npm view cyberhand-cli@VERSION version bin os cpu` or the corresponding Harness package. Expect the long and short names in `bin`. The postinstall hook selects the native program for this host. Allow it for the selected packages only and leave `--ignore-scripts` off.

| Selection | User's global npm prefix |
| --- | --- |
| CLI | `npm i -g --allow-scripts=cyberhand-cli cyberhand-cli@VERSION` |
| Harness | `npm i -g --allow-scripts=cyberhand-harness cyberhand-harness@VERSION` |
| Both | `npm i -g "--allow-scripts=cyberhand-cli,cyberhand-harness" cyberhand-cli@VERSION cyberhand-harness@VERSION` |

npm manages both names. Find the prefix with `npm prefix -g`. Commands live directly there on Windows and in its `bin` directory on Linux. Repair missing npm shims through npm.

## Cargo prerequisites

Check the selected version's Rust requirement in `Cargo.toml` or `cargo info`. The pre-release snapshot requires Rust 1.95+, C and C++ compilers, CMake and NASM on x86-64. Windows uses the MSVC target and Visual Studio C++ desktop tools. Linux GNU needs static `libstdc++.a`.

### From a checkout

Use a trusted [CyberHand](https://github.com/MoYeRanqianzhi/CyberHand) revision with the requested targets. Run from the checkout root so Cargo loads its `.cargo/config.toml`. Select one line per requested component, in order for both.

```sh
cargo install --locked --path . --target-dir target
cargo install --locked --path crates/harness --target-dir target
```

### From crates.io

Check the exact crate's binary targets, for example with `cargo info cyberhand-cli@VERSION` and its published manifest. For registry builds outside the checkout, set the platform flags in a dedicated shell so the runtime links statically.

```powershell
$env:RUSTFLAGS = '-C target-feature=+crt-static'
```

```sh
export CXXSTDLIB_x86_64_unknown_linux_gnu=''
export RUSTFLAGS='-C link-arg=-l:libstdc++.a'
```

Run only the requested line, or both for the full installation.

```sh
cargo install --locked --version '=VERSION' cyberhand-cli
cargo install --locked --version '=VERSION' cyberhand-harness
```

For either Cargo method, use the installed executable in Cargo's reported bin directory for the [alias and verification steps](../SKILL.md#programs). Repeat after adding a second component.
