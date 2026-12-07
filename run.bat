@echo off
REM ===========================================================================
REM  run.bat - CHAY TRUC TIEP tu ma nguon (khong build san pham).
REM
REM  Muc dich: bat loi TRUOC khi chay build.bat (build 9 san pham mat vai phut
REM  va can toolchain cross). Script nay chi can `cargo`.
REM
REM    run.bat                    -> chay `sezoy-creator help`
REM    run.bat <lenh> [...]       -> cargo run --release -- <lenh> [...]
REM    run.bat gui                -> mo GUI (serve) o http://127.0.0.1:8765
REM    run.bat test               -> cargo test (toan bo)
REM    run.bat check              -> cargo fmt --check + clippy -D warnings + test
REM    run.bat examples           -> liet ke example
REM    run.bat ex <ten> [...]     -> cargo run --release --example <ten> -- [...]
REM    run.bat --debug ...        -> dung profile debug
REM ===========================================================================
setlocal EnableExtensions EnableDelayedExpansion
set "REPO=%~dp0"
if "%REPO:~-1%"=="\" set "REPO=%REPO:~0,-1%"
pushd "%REPO%" || ( echo [run:loi] khong vao duoc "%REPO%" & exit /b 1 )

where cargo >nul 2>&1
if errorlevel 1 (
  echo [run:loi] khong thay cargo. Cai rustup: https://rustup.rs
  popd & exit /b 1
)
for /f "tokens=2" %%v in ('cargo --version') do echo [run] cargo %%v

set "PROFILE=--release"
set "CMD=%~1"
if "%CMD%"=="" set "CMD=help"
REM tach --debug
if /I "%CMD%"=="--debug" ( set "PROFILE=" & shift & set "CMD=%~1" & if "%CMD%"=="" set "CMD=help" ) else ( shift )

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
  cargo fmt --check || ( echo [run:loi] fmt & popd & exit /b 1 )
  echo [run] 2/3 cargo clippy -D warnings
  cargo clippy --all-targets -- -D warnings || ( echo [run:loi] clippy & popd & exit /b 1 )
  echo [run] 3/3 cargo test
  cargo test
  set "RC=%ERRORLEVEL%"
  popd & exit /b %RC%
)
if /I "%CMD%"=="examples" (
  echo [run] cac example:
  for %%f in (examples\*.rs) do echo   %%~nf
  popd & exit /b 0
)
if /I "%CMD%"=="ex" goto run_example
if /I "%CMD%"=="example" goto run_example

echo [run] cargo run %PROFILE% -- %CMD% %*
cargo run %PROFILE% -- %CMD% %*
set "RC=%ERRORLEVEL%"
popd & exit /b %RC%

:run_example
set "NAME=%~1"
if "%NAME%"=="" ( echo [run:loi] thieu ten example. Xem: run.bat examples & popd & exit /b 2 )
shift
echo [run] cargo run %PROFILE% --example %NAME% -- %*
cargo run %PROFILE% --example %NAME% -- %*
set "RC=%ERRORLEVEL%"
popd & exit /b %RC%
:do_gui
if "%SEZOY_BASE_URL%"=="" set "SEZOY_BASE_URL=https://saas.tekdt.org"
if "%SEZOY_LABEL%"=="" set "SEZOY_LABEL=local"
if "%SEZOY_OUT%"=="" set "SEZOY_OUT=%REPO%\.run-out"
if "%SEZOY_RES%"=="" set "SEZOY_RES=local-resource"
if "%SEZOY_BIND%"=="" set "SEZOY_BIND=127.0.0.1:8765"
REM assets mac dinh <repo>\assets: thieu thi buoc 2 cua wizard khong bao gio ready.
if "%SEZOY_ASSETS%"=="" set "SEZOY_ASSETS=%REPO%\assets"
if not exist "%SEZOY_OUT%" mkdir "%SEZOY_OUT%"
if not exist "%SEZOY_ASSETS%" mkdir "%SEZOY_ASSETS%"
echo [run] GUI: http://%SEZOY_BIND%  - Ctrl+C de dung
echo [run]   base=%SEZOY_BASE_URL% label=%SEZOY_LABEL% out=%SEZOY_OUT% res=%SEZOY_RES%
echo [run]   assets=%SEZOY_ASSETS%
dir /b "%SEZOY_ASSETS%" >nul 2>&1
if errorlevel 1 echo [run]   CANH BAO: %SEZOY_ASSETS% rong - buoc 2 se bao thieu asset.
REM OD-189: GUI tao media can .iso iPXE (--iso). Nhan danh sach qua SEZOY_ISO
REM (nhieu file cach nhau bang ';'). Thieu thi nut tao media bao 'no_iso'.
set "ISOARGS="
if defined SEZOY_ISO (
  for %%i in ("%SEZOY_ISO:;=" "%") do set "ISOARGS=!ISOARGS! --iso %%i"
  echo [run]   iso=%SEZOY_ISO%
) else (
  echo [run]   CANH BAO: chua co SEZOY_ISO - nut tao media se bao 'no_iso'.
  echo [run]   Dat: set SEZOY_ISO=C:\duong\dan\ipxe-x86_64-sb.iso  roi chay lai
)
set "A=serve --base-url %SEZOY_BASE_URL% --label %SEZOY_LABEL% --out-dir %SEZOY_OUT% --resource-id %SEZOY_RES% --bind %SEZOY_BIND% --assets-dir %SEZOY_ASSETS%!ISOARGS!"
cargo run %PROFILE% -- %A%
set "RC=%ERRORLEVEL%"
popd & exit /b %RC%
