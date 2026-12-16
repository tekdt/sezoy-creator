@echo off
REM ===========================================================================
REM  run.bat - CHAY TRUC TIEP tu ma nguon (khong build san pham).
REM
REM  Muc dich: bat loi TRUOC khi chay build.bat (build 9 san pham mat vai phut
REM  va can toolchain cross). Script nay chi can `cargo`.
REM
REM    run.bat                    -> mo GUI (serve) o http://127.0.0.1:8765
REM    run.bat help               -> chay `sezoy-creator help`
REM    run.bat <lenh> [...]       -> build roi chay thang sezoy-creator.exe
REM    run.bat gui                -> mo GUI (serve) o http://127.0.0.1:8765
REM    run.bat test               -> cargo test (toan bo)
REM    run.bat check              -> cargo fmt --check + clippy -D warnings + test
REM    run.bat examples           -> liet ke example
REM    run.bat ex <ten> [...]     -> build example roi chay thang file exe
REM    run.bat --debug ...        -> dung profile debug
REM ===========================================================================
setlocal EnableExtensions EnableDelayedExpansion
set "REPO=%~dp0"
if "%REPO:~-1%"=="\" set "REPO=%REPO:~0,-1%"
pushd "%REPO%" || ( echo [run:error] cannot enter "%REPO%" & exit /b 1 )

where cargo >nul 2>&1
if errorlevel 1 (
  echo [run:error] cargo not found. Install rustup: https://rustup.rs
  popd & exit /b 1
)
for /f "tokens=2" %%v in ('cargo --version') do echo [run] cargo %%v

set "PROFILE=--release"
set "CMD=%~1"
if "%CMD%"=="" set "CMD=gui"
REM tach --debug
if /I "%CMD%"=="--debug" ( set "PROFILE=" & shift & set "CMD=%~1" & if "%CMD%"=="" set "CMD=gui" ) else ( shift )

REM --- GUI: dung goto (khong block ngoac) vi gia tri mac dinh chua ':' va '(' ---
if /I "%CMD%"=="gui" goto do_gui
if /I "%CMD%"=="test" (
  echo [run] cargo test
  cargo test
  set "RC=%ERRORLEVEL%"
  popd & exit /b %RC%
)
if /I "%CMD%"=="check" (
  echo [run] 1/3 cargo fmt --check
  cargo fmt --check || ( echo [run:error] fmt failed & popd & exit /b 1 )
  echo [run] 2/3 cargo clippy -D warnings
  cargo clippy --all-targets -- -D warnings || ( echo [run:error] clippy failed & popd & exit /b 1 )
  echo [run] 3/3 cargo test
  cargo test
  set "RC=%ERRORLEVEL%"
  popd & exit /b %RC%
)
if /I "%CMD%"=="examples" (
  echo [run] examples:
  for %%f in (examples\*.rs) do echo   %%~nf
  popd & exit /b 0
)
if /I "%CMD%"=="ex" goto run_example
if /I "%CMD%"=="example" goto run_example

REM CH-1249: build truoc roi chay thang exe. `cargo run` la wrapper — Ctrl+C
REM lam cargo in loi "process didn't exit successfully ... 0xc000013a".
echo [run] cargo build %PROFILE%
cargo build %PROFILE% --bin sezoy-creator
if errorlevel 1 ( echo [run:error] build failed & popd & exit /b 1 )
set "EXE=%REPO%\target\debug\sezoy-creator.exe"
if defined PROFILE set "EXE=%REPO%\target\release\sezoy-creator.exe"
echo [run] "%EXE%" %CMD% %*
"%EXE%" %CMD% %*
set "RC=%ERRORLEVEL%"
popd & exit /b %RC%

:run_example
set "NAME=%~1"
if "%NAME%"=="" ( echo [run:error] missing example name. See: run.bat examples & popd & exit /b 2 )
shift
echo [run] cargo build %PROFILE% --example %NAME%
cargo build %PROFILE% --example %NAME%
if errorlevel 1 ( echo [run:error] build failed & popd & exit /b 1 )
set "EXEDIR=%REPO%\target\debug\examples"
if defined PROFILE set "EXEDIR=%REPO%\target\release\examples"
echo [run] "%EXEDIR%\%NAME%.exe" %*
"%EXEDIR%\%NAME%.exe" %*
set "RC=%ERRORLEVEL%"
popd & exit /b %RC%
:do_gui
if "%SEZOY_BASE_URL%"=="" set "SEZOY_BASE_URL=https://tekdt.org"
if "%SEZOY_LABEL%"=="" set "SEZOY_LABEL=local"
if "%SEZOY_OUT%"=="" set "SEZOY_OUT=%REPO%\.run-out"
if "%SEZOY_RES%"=="" set "SEZOY_RES=local-resource"
if "%SEZOY_BIND%"=="" set "SEZOY_BIND=127.0.0.1:8765"
REM assets mac dinh <repo>\assets: thieu thi buoc 2 cua wizard khong bao gio ready.
if "%SEZOY_ASSETS%"=="" set "SEZOY_ASSETS=%REPO%\assets"
if not exist "%SEZOY_OUT%" mkdir "%SEZOY_OUT%"
if not exist "%SEZOY_ASSETS%" mkdir "%SEZOY_ASSETS%"
REM CH-1239: ipxe-shim.efi/ipxe.efi la asset MustBundle (SEZOY tu build, khong
REM co nguon tai) - neu may co repo SEZOY anh em va assets con thieu thi chep
REM vao (Check Asset van kiem hash ghim truoc khi dung).
set "SEZOY_TOOLS=%REPO%\..\SEZOY\Tools\Bootloaders\ipxe_x86_64-sb"
if exist "%SEZOY_TOOLS%\ipxe-shim.efi" if not exist "%SEZOY_ASSETS%\ipxe-shim.efi" copy /y "%SEZOY_TOOLS%\ipxe-shim.efi" "%SEZOY_ASSETS%\ipxe-shim.efi" >nul
if exist "%SEZOY_TOOLS%\ipxe.efi" if not exist "%SEZOY_ASSETS%\ipxe.efi" copy /y "%SEZOY_TOOLS%\ipxe.efi" "%SEZOY_ASSETS%\ipxe.efi" >nul
REM CH-1253: bo cong cu GRUB2 (grub-mkimage + i386-pc) de media boot duoc
REM Legacy BIOS (MBR 440 byte + core.img). `serve` tu giai nen
REM grub-2.16-for-windows.zip trong assets neu thu muc con thieu; van truyen
REM duong dan de tai su dung va de nhin thay trong log.
set "SEZOY_GRUB=%SEZOY_ASSETS%\grub-toolkit"
echo [run] GUI: http://%SEZOY_BIND%
echo [run]   base=%SEZOY_BASE_URL% label=%SEZOY_LABEL% out=%SEZOY_OUT% res=%SEZOY_RES%
echo [run]   assets=%SEZOY_ASSETS%
dir /b "%SEZOY_ASSETS%" >nul 2>&1
if errorlevel 1 echo [run]   WARNING: %SEZOY_ASSETS% is empty - wizard step 2 will report missing assets.
set "A=serve --base-url %SEZOY_BASE_URL% --label %SEZOY_LABEL% --out-dir %SEZOY_OUT% --resource-id %SEZOY_RES% --bind %SEZOY_BIND% --assets-dir %SEZOY_ASSETS% --grub-toolkit %SEZOY_GRUB%"
REM `start /b` starts the child in a NEW process group, and Windows then
REM ignores Ctrl+C for it: closing the terminal left the server running and the
REM next `cargo build` failed with error 5 (Access is denied) on the locked exe.
REM The GUI now gets its own console window: that window is the foreground
REM process group, so Ctrl+C is delivered and the server stops. A leftover
REM instance is killed first so `cargo build` can always overwrite the exe.
echo [run] stopping any previous sezoy-creator.exe
taskkill /F /IM sezoy-creator.exe >nul 2>&1
echo [run] cargo build %PROFILE%
cargo build %PROFILE% --bin sezoy-creator
if errorlevel 1 ( echo [run:error] build failed & popd & exit /b 1 )
set "EXE=%REPO%\target\debug\sezoy-creator.exe"
if defined PROFILE set "EXE=%REPO%\target\release\sezoy-creator.exe"
echo [run] GUI opens in the "SEZOY Creator" window - press Ctrl+C there to stop.
start "SEZOY Creator" "%EXE%" %A%
popd & exit /b 0
