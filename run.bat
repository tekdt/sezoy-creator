@echo off
REM ===========================================================================
REM  run.bat - CHAY TRUC TIEP tu ma nguon (khong build san pham).
REM
REM  Muc dich: bat loi TRUOC khi chay build.bat (build 9 san pham mat vai phut
REM  va can toolchain cross). Script nay chi can `cargo`.
REM
REM    run.bat                    -> chay `sezoy-creator help`
REM    run.bat <lenh> [...]       -> cargo run --release -- <lenh> [...]
REM    run.bat test               -> cargo test (toan bo)
REM    run.bat check              -> cargo fmt --check + clippy -D warnings + test
REM    run.bat examples           -> liet ke example
REM    run.bat ex <ten> [...]     -> cargo run --release --example <ten> -- [...]
REM    run.bat --debug ...        -> dung profile debug
REM ===========================================================================
setlocal EnableExtensions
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