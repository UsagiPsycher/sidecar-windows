@echo off
rem Builds the Windows client and the host simulator. Needs Rust (MSVC toolchain) and Node.js.
setlocal
cd /d "%~dp0"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
pushd client-windows
if not exist node_modules call npm ci || exit /b 1
call npx tauri build --no-bundle || exit /b 1
popd
cargo build --release -p scw-sim || exit /b 1
echo.
echo Built: target\release\scw-client.exe and target\release\scw-sim.exe
