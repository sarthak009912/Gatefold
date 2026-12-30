@echo off
setlocal
pushd "%~dp0" || exit /b 1
where cargo.exe >nul 2>&1
if errorlevel 1 (
    echo Install Rust for Windows x64 MSVC from https://rustup.rs/ and reopen this launcher.
    goto failed
)
echo Building Gatefold. The first run downloads the locked dependencies and may take several minutes.
cargo.exe run --locked --target x86_64-pc-windows-msvc
if errorlevel 1 goto failed
popd
exit /b 0

:failed
echo See README.md for the Windows SDK and C++ toolchain requirements.
pause
popd
exit /b 1
