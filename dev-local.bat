@echo off
setlocal
rem ============================================================
rem workbuddy-switch Windows launcher - double-click or run from cmd.
rem
rem Thin wrapper around the SAME cross-platform dev entry point:
rem   npx tauri dev
rem     -> beforeDevCommand: npm run dev:desktop
rem          node scripts/prepare-agent-companion.mjs dev && vite
rem     -> DevCommand: cargo run --no-default-features
rem
rem On a fresh checkout this script bootstraps what dev mode needs:
rem   1. node_modules           (npm ci, via CN mirror to avoid ECONNRESET)
rem   2. .cargo/config.toml      (Windows GNU DLL link compat for MSYS2 binutils)
rem   3. Agent Companion runtime + public/companion assets
rem   4. dist/                   (required by tauri::generate_context!)
rem Then it launches `tauri dev` via the local @tauri-apps/cli.
rem
rem Robustness:
rem   - All paths derive from %~dp0, so no drive letter is hardcoded.
rem   - Some Windows machines have a broken global npm in %APPDATA%\npm
rem     (e.g. missing make-fetch-happen/lib/cache/policy.js, which breaks
rem     `npx`) that shadows the healthy npm bundled with Node. A temporary
rem     shim dir is prepended to PATH so THIS script and every child process
rem     (including tauri's beforeDevCommand `npm run dev:desktop`) always use
rem     the npm/npx bundled with the active Node.js install.
rem   - The CN npm mirror is set for this process only (does not modify
rem     global npm config).
rem
rem Usage:
rem   dev-local.bat            bootstrap (if needed) and launch dev mode
rem   dev-local.bat --check    verify toolchain and prerequisites only
rem ============================================================
cd /d "%~dp0"
set "ROOT=%~dp0"

rem Prefer CN npm mirror for commands spawned by this script.
if not defined npm_config_registry set "npm_config_registry=https://registry.npmmirror.com"

echo [dev-local] root: %ROOT%

where node >nul 2>&1
if errorlevel 1 (
    echo [dev-local] ERROR: Node.js not found on PATH.
    echo [dev-local] Install Node.js 22+, then re-run this script.
    pause
    exit /b 1
)
where cargo >nul 2>&1
if errorlevel 1 (
    echo [dev-local] ERROR: cargo not found on PATH. Install the Rust toolchain.
    pause
    exit /b 1
)

rem --- Resolve the npm/npx bundled with the active Node.js install ---
for /f "delims=" %%I in ('node -e "console.log(require('path').dirname(process.execPath))"') do set "NODE_DIR=%%I"
if not defined NODE_DIR (
    echo [dev-local] ERROR: could not determine Node.js install directory.
    pause
    exit /b 1
)
set "NPM_CLI=%NODE_DIR%\node_modules\npm\bin\npm-cli.js"
if not exist "%NPM_CLI%" (
    echo [dev-local] ERROR: bundled npm-cli.js not found:
    echo [dev-local]   %NPM_CLI%
    pause
    exit /b 1
)

rem Shim out any broken global npm on PATH (e.g. %APPDATA%\npm).
set "SHIM_DIR=%TEMP%\workbuddy-switch-dev-local-shim"
if not exist "%SHIM_DIR%" mkdir "%SHIM_DIR%"
> "%SHIM_DIR%\npm.cmd" echo @echo off
>> "%SHIM_DIR%\npm.cmd" echo call "%NODE_DIR%\node.exe" "%NPM_CLI%" %%*
if exist "%NODE_DIR%\node_modules\npm\bin\npx-cli.js" (
    > "%SHIM_DIR%\npx.cmd" echo @echo off
    >> "%SHIM_DIR%\npx.cmd" echo call "%NODE_DIR%\node.exe" "%NODE_DIR%\node_modules\npm\bin\npx-cli.js" %%*
) else (
    > "%SHIM_DIR%\npx.cmd" echo @echo off
    >> "%SHIM_DIR%\npx.cmd" echo call "%NODE_DIR%\node.exe" "%NPM_CLI%" exec %%*
)
set "PATH=%SHIM_DIR%;%PATH%"

echo [dev-local] node dir: %NODE_DIR%
echo [dev-local] npm shim: %SHIM_DIR%

if /i "%~1"=="--check" (
    echo [dev-local] === toolchain ===
    call node --version
    call npm --version
    call cargo --version
    call rustc --version
    echo [dev-local] === prerequisites ===
    if exist "node_modules" (echo [dev-local] node_modules       OK) else (echo [dev-local] node_modules       MISSING)
    if exist "node_modules\.bin\tauri.cmd" (echo [dev-local] local tauri cli    OK) else (echo [dev-local] local tauri cli    MISSING)
    if exist "dist\index.html" (echo [dev-local] dist              OK) else (echo [dev-local] dist              MISSING)
    if exist "src-tauri\binaries\agent-studio-runtime-*.exe" (echo [dev-local] companion runtime  OK) else (echo [dev-local] companion runtime  MISSING)
    if exist ".cargo\config.toml" (echo [dev-local] .cargo\config     OK) else (echo [dev-local] .cargo\config     MISSING)
    echo [dev-local] OK. Launch with dev-local.bat.
    exit /b 0
)

rem --- 1. Node dependencies ---
if not exist "node_modules" (
    echo [dev-local] installing node dependencies ^(npm ci^) ...
    call npm ci
    if errorlevel 1 (
        echo [dev-local] ERROR: npm ci failed.
        pause
        exit /b 1
    )
)

rem --- 2. Windows GNU linker compat config ---
if not exist ".cargo\config.toml" (
    echo [dev-local] writing .cargo\config.toml ^(MSYS2 binutils link compat^) ...
    if not exist ".cargo" mkdir ".cargo"
    (
        echo # MSYS2 binutils exports too many symbols when linking the Tauri DLL:
        echo # `export ordinal too large`. Exclude static-lib symbols to avoid it.
        echo [target.x86_64-pc-windows-gnu]
        echo rustflags = ["-C", "link-arg=-Wl,--exclude-libs,ALL"]
    ) > ".cargo\config.toml"
)

rem --- 3. Agent Companion runtime + assets ---
if not exist "src-tauri\binaries\agent-studio-runtime-*.exe" (
    echo [dev-local] preparing Agent Companion runtime ...
    call node scripts\prepare-agent-companion.mjs dev
    if errorlevel 1 (
        echo [dev-local] ERROR: prepare-agent-companion failed.
        pause
        exit /b 1
    )
)

rem --- 4. dist/ for generate_context! ---
if not exist "dist\index.html" (
    echo [dev-local] building frontend dist ...
    call npm run build
    if errorlevel 1 (
        echo [dev-local] ERROR: npm run build failed.
        pause
        exit /b 1
    )
)

rem --- Launch dev mode: prefer project-local Tauri CLI over global npx ---
echo [dev-local] starting workbuddy-switch in dev mode ^(tauri dev^) ...
if exist "node_modules\.bin\tauri.cmd" (
    call "%ROOT%node_modules\.bin\tauri.cmd" dev
) else (
    call npx tauri dev
)
set "RC=%ERRORLEVEL%"
echo.
echo [dev-local] exited with code %RC%. Keep this window open to read any error above.
pause
exit /b %RC%
