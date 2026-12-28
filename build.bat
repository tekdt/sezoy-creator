@echo off
REM ===========================================================================
REM  build.bat - build 9 dich cho SEZOY Bootstrap Creator
REM              (Windows .exe + Linux musl + goi .deb) x amd64/i386/arm64.
REM
REM  Chay tren Windows. Script TU KIEM va TU CAI moi thu con thieu:
REM    - rustup/cargo, cac rust target (i686/x86_64/aarch64 x msvc/musl)
REM    - Linux musl: qua zig + cargo-zigbuild (mac dinh) hoac qua WSL Debian
REM    - toolset MSVC ARM64 + LLVM/clang (ring can clang cho aarch64)
REM    - dong goi .deb bang crate Rust `pack-deb` (khong can Python)
REM
REM  Creator la repo cong khai (khong lam roi ma nguon). San pham trong dist\:
REM    sezoy-creator-windows-{amd64,i386,arm64}.exe   (CRT tinh, chay duoc WinPE)
REM    sezoy-creator-linux-{amd64,i386,arm64}         (musl tinh, khong glibc)
REM    sezoy-creator_{amd64,i386,arm64}.deb (fixed name, no version in the file name; cai tren moi ho Debian)
REM
REM  Cu phap:
REM    build.bat [--backend zig^|wsl^|auto] [--windows-only] [--linux-only]
REM              [--win-arch amd64^|i386^|arm64] [--no-deb] [--dist <thu-muc>]
REM ===========================================================================
setlocal EnableExtensions EnableDelayedExpansion
set "WSL_UTF8=1"
set "REPO=%~dp0"
if "%REPO:~-1%"=="\" set "REPO=%REPO:~0,-1%"
set "BACKEND=zig"
set "DO_WIN=1"
set "DO_LINUX=1"
set "DO_DEB=1"
set "DIST=dist"
set "BIN=sezoy-creator"
set "ZIG_VERSION=0.17.1"
set "TOOLS=%LOCALAPPDATA%\sezoy-creator-tools"

:parse
if "%~1"=="" goto end_parse
if /I "%~1"=="--backend"      ( set "BACKEND=%~2" & shift & shift & goto parse )
if /I "%~1"=="--windows-only" ( set "DO_LINUX=0" & shift & goto parse )
if /I "%~1"=="--linux-only"   ( set "DO_WIN=0" & shift & goto parse )
if /I "%~1"=="--no-deb"       ( set "DO_DEB=0" & shift & goto parse )
if /I "%~1"=="--dist"         ( set "DIST=%~2" & shift & shift & goto parse )
if /I "%~1"=="--win-arch"     ( set "WIN_ARCH=%~2" & shift & shift & goto parse )
echo [build] tham so la: %~1 & shift & goto parse
:end_parse

pushd "%REPO%" || ( echo [build:loi] khong vao duoc "%REPO%" & exit /b 1 )
if not exist "%DIST%" mkdir "%DIST%"

echo ============================================================
echo  SEZOY Bootstrap Creator - build  (backend=%BACKEND%)
echo ============================================================

REM -- Rust -------------------------------------------------------------------
call :ensure_cargo
if errorlevel 1 exit /b 1

echo [build] them rust target (idempotent)...
rustup target add i686-pc-windows-msvc x86_64-pc-windows-msvc aarch64-pc-windows-msvc i686-unknown-linux-musl x86_64-unknown-linux-musl aarch64-unknown-linux-musl
if errorlevel 1 ( echo [build:loi] rustup target add that bai & exit /b 1 )

set "RC=0"
if "%DO_WIN%"=="1"   ( call :build_win || set "RC=1" )
if "%DO_LINUX%"=="1" (
  if /I "%BACKEND%"=="wsl" (
    call :build_linux_wsl
    if errorlevel 1 set "RC=1"
  ) else (
    call :build_linux_zig
    if errorlevel 1 set "RC=1"
    if "%DO_DEB%"=="1" (
      call :pack_deb
      if errorlevel 1 set "RC=1"
    )
  )
)

echo.
if "%RC%"=="0" (
  echo [build] XONG. San pham trong "%DIST%":
  dir /b "%DIST%"
) else (
  echo [build:loi] co dich build that bai ^(xem log phia tren^).
)
popd
exit /b %RC%

REM ===========================================================================
REM  :ensure_cargo
REM ===========================================================================
:ensure_cargo
where cargo >nul 2>nul
if not errorlevel 1 (
  for /f "delims=" %%v in ('cargo --version') do echo [build] %%v
  exit /b 0
)
echo [build] chua co cargo -^> cai rustup...
set "RUSTUP_INIT=%TEMP%\rustup-init.exe"
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
  "try { Invoke-WebRequest -UseBasicParsing -Uri https://win.rustup.rs/x86_64 -OutFile '%RUSTUP_INIT%' } catch { exit 2 }"
if errorlevel 1 (
  echo [build:loi] khong tai duoc rustup-init. Cai tay: winget install Rustlang.Rustup
  exit /b 1
)
"%RUSTUP_INIT%" -y --profile minimal --default-toolchain stable
if errorlevel 1 ( echo [build:loi] cai rustup that bai & exit /b 1 )
set "PATH=%USERPROFILE%\.cargo\bin;!PATH!"
where cargo >nul 2>nul || ( echo [build:loi] cai cargo xong nhung khong thay trong PATH & exit /b 1 )
exit /b 0

REM ===========================================================================
REM  :suffix <rust-target>  ->  SUF = i386|amd64|arm64
REM ===========================================================================
:suffix
set "SUF="
echo %~1 | findstr /I /B "i686"    >nul && set "SUF=i386"
echo %~1 | findstr /I /B "x86_64"  >nul && set "SUF=amd64"
echo %~1 | findstr /I /B "aarch64" >nul && set "SUF=arm64"
exit /b 0

REM ===========================================================================
REM  :build_win  (3 dich .exe, MSVC, CRT tinh)
REM ===========================================================================
:build_win
echo.
echo [build] === Windows targets ===
REM --win-arch: chi build mot kien truc (.exe) thay vi ca 3. Khong truyen
REM thi build ca amd64/i386/arm64 nhu cu. Toolset ARM64 + clang chi can
REM khi dich arm64 nam trong danh sach.
set "WANT_AMD64=1"
set "WANT_I386=1"
set "WANT_ARM64=1"
if defined WIN_ARCH (
  set "WANT_AMD64=0"
  set "WANT_I386=0"
  set "WANT_ARM64=0"
  if /I "%WIN_ARCH%"=="amd64" set "WANT_AMD64=1"
  if /I "%WIN_ARCH%"=="i386"  set "WANT_I386=1"
  if /I "%WIN_ARCH%"=="arm64" set "WANT_ARM64=1"
)
REM `ring` bien dich phan C nen can cl.exe cho ca 3 dich; ARM64 la thuong thieu.
if "%WANT_ARM64%"=="1" call :ensure_arm64_tools
REM `ring` bat buoc dung clang cho aarch64-pc-windows-msvc.
if "%WANT_ARM64%"=="1" call :ensure_clang
set "WIN_RC=0"
if "%WANT_I386%"=="1" (
  call :win_one i686-pc-windows-msvc
  if errorlevel 1 set "WIN_RC=1"
)
if "%WANT_AMD64%"=="1" (
  call :win_one x86_64-pc-windows-msvc
  if errorlevel 1 set "WIN_RC=1"
)
if "%WANT_ARM64%"=="1" (
  call :win_arm64
  if errorlevel 1 set "WIN_RC=1"
)
exit /b !WIN_RC!

:win_one
call :suffix %~1
echo [build] build %~1
cargo build --release --target %~1 --bin %BIN%
if errorlevel 1 ( echo [build:loi] build %~1 that bai. & exit /b 1 )
copy /Y "target\%~1\release\%BIN%.exe" "%DIST%\sezoy-creator-windows-!SUF!.exe" >nul
echo   -^> %DIST%\sezoy-creator-windows-!SUF!.exe
exit /b 0

:win_arm64
echo [build] build aarch64-pc-windows-msvc
REM vcvarsall x64_arm64 dat INCLUDE/LIB SDK + MSVC arm64 de clang thay header.
if defined VSINST if exist "!VSINST!\VC\Auxiliary\Build\vcvarsall.bat" (
  call "!VSINST!\VC\Auxiliary\Build\vcvarsall.bat" x64_arm64 >nul
)
set "CC_aarch64_pc_windows_msvc=clang"
set "AR_aarch64_pc_windows_msvc=llvm-lib"
cargo build --release --target aarch64-pc-windows-msvc --bin %BIN%
if errorlevel 1 (
  echo [build:loi] build aarch64-pc-windows-msvc that bai.
  echo   Can toolset MSVC ARM64 + LLVM/clang - xem BUILD.md.
  exit /b 1
)
copy /Y "target\aarch64-pc-windows-msvc\release\%BIN%.exe" "%DIST%\sezoy-creator-windows-arm64.exe" >nul
echo   -^> %DIST%\sezoy-creator-windows-arm64.exe
exit /b 0

REM ===========================================================================
REM  :ensure_arm64_tools  - bao dam co cl.exe (host x64) cho dich ARM64
REM ===========================================================================
:ensure_arm64_tools
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "!VSWHERE!" (
  echo [build] khong thay vswhere.exe - bo qua kiem toolset ARM64.
  exit /b 0
)
set "VSINST="
for /f "usebackq delims=" %%i in (`"!VSWHERE!" -latest -products * -property installationPath`) do set "VSINST=%%i"
if not defined VSINST (
  echo [build] khong thay Visual Studio - bo qua kiem toolset ARM64.
  exit /b 0
)
call :have_arm64_cl
if not errorlevel 1 (
  echo [build] toolset MSVC ARM64: co san
  exit /b 0
)
echo [build] thieu toolset MSVC ARM64 -^> tu cai qua VS Installer ^(co the mat vai phut^)...
"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\setup.exe" modify --installPath "!VSINST!" --add Microsoft.VisualStudio.Component.VC.Tools.ARM64 --quiet --norestart --nocache
call :have_arm64_cl
if not errorlevel 1 (
  echo [build] toolset MSVC ARM64: da cai
  exit /b 0
)
echo [build] CANH BAO: tu cai toolset ARM64 that bai - dich arm64 .exe se bi bo qua.
exit /b 0

:have_arm64_cl
set "ARM64_CL="
if defined VSINST (
  for /d %%d in ("!VSINST!\VC\Tools\MSVC\*") do (
    if exist "%%~d\bin\Hostx64\arm64\cl.exe" set "ARM64_CL=1"
  )
)
if defined ARM64_CL exit /b 0
exit /b 1

REM ===========================================================================
REM  :ensure_clang  - ring bat buoc clang cho aarch64-pc-windows-msvc
REM ===========================================================================
:ensure_clang
where clang >nul 2>nul
if not errorlevel 1 exit /b 0
if exist "%ProgramFiles%\LLVM\bin\clang.exe" (
  set "PATH=%ProgramFiles%\LLVM\bin;!PATH!"
  echo [build] clang: dung %ProgramFiles%\LLVM\bin
  exit /b 0
)
echo [build] thieu clang (ring can cho aarch64) -^> tu cai LLVM qua winget...
where winget >nul 2>nul
if errorlevel 1 (
  echo [build] khong co winget - cai LLVM tay tu https://releases.llvm.org/
  exit /b 0
)
REM ⚠️ R11: KHONG de winget treo vo han. `--disable-interactivity` VAN co the
REM treo (cho UAC hoac source lock — da do 2026-12-01: winget chay 40 phut, CPU
REM 0.39s => dung cho). Chay nen + timeout 15 phut; qua han thi bao ro va BO QUA
REM nhanh arm64 (dich khac van build). Cai tay bang goi chinh thuc:
REM   winget install LLVM.LLVM
REM   hoac https://github.com/llvm/llvm-project/releases (LLVM-<v>-win64.exe)
start "" /b winget install --id LLVM.LLVM -e --silent --accept-package-agreements --accept-source-agreements --disable-interactivity
set "WINGET_WAIT=0"
:wait_llvm
if exist "%ProgramFiles%\LLVM\bin\clang.exe" goto llvm_ok
if %WINGET_WAIT% GEQ 30 goto llvm_timeout
timeout /t 30 /nobreak >nul
set /a WINGET_WAIT+=1
goto wait_llvm
:llvm_timeout
echo [build] CANH BAO: het 15 phut, LLVM chua cai xong (winget treo?) - dich arm64 .exe se bi BO QUA.
echo [build]   Cai tay: winget install LLVM.LLVM  hoac  LLVM-<v>-win64.exe tu github.com/llvm/llvm-project/releases
exit /b 0
:llvm_ok
set "PATH=%ProgramFiles%\LLVM\bin;!PATH!"
echo [build] clang: da cai
exit /b 0

REM ===========================================================================
REM  :build_linux_zig  (3 dich musl, cross-build tren Windows bang zig)
REM ===========================================================================
:build_linux_zig
echo.
echo [build] === Linux musl targets (zig) ===
call :ensure_zig
if errorlevel 1 exit /b 1
set "LX_RC=0"
for %%T in (i686-unknown-linux-musl x86_64-unknown-linux-musl aarch64-unknown-linux-musl) do (
  call :suffix %%T
  echo [build] zigbuild %%T
  cargo zigbuild --release --target %%T --bin %BIN%
  if errorlevel 1 (
    echo [build:loi] zigbuild %%T that bai.
    set "LX_RC=1"
  ) else (
    copy /Y "target\%%T\release\%BIN%" "%DIST%\sezoy-creator-linux-!SUF!" >nul
    echo   -^> %DIST%\sezoy-creator-linux-!SUF!
  )
)
exit /b !LX_RC!

REM ===========================================================================
REM  :ensure_zig  - tai zig chinh thuc tu ziglang.org (KHONG can Python)
REM ===========================================================================
:ensure_zig
where zig >nul 2>nul
if not errorlevel 1 goto zig_ok
REM Cache local: %LOCALAPPDATA%\sezoy-creator-tools\zig-*-windows-*\
for /d %%d in ("!TOOLS!\zig-*-windows-*") do (
  if exist "%%~d\zig.exe" set "ZIGDIR=%%~d"
)
if defined ZIGDIR (
  set "PATH=!ZIGDIR!;!PATH!"
  echo [build] zig: dung cache !ZIGDIR!
  goto zig_ok
)
echo [build] chua co zig -^> tai zig %ZIG_VERSION%...
if not exist "!TOOLS!" mkdir "!TOOLS!"
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
  "$ErrorActionPreference='Stop'; $v='%ZIG_VERSION%'; $t='%TOOLS%'; $z=Join-Path $t ('zig-'+$v+'.zip'); Invoke-WebRequest -UseBasicParsing -Uri ('https://ziglang.org/download/'+$v+'/zig-x86_64-windows-'+$v+'.zip') -OutFile $z; Expand-Archive -Path $z -DestinationPath $t -Force; Remove-Item $z -Force"
set "ZIGDIR="
for /d %%d in ("!TOOLS!\zig-*-windows-*") do (
  if exist "%%~d\zig.exe" set "ZIGDIR=%%~d"
)
if not defined ZIGDIR ( echo [build:loi] tai/giai nen zig that bai & exit /b 1 )
set "PATH=!ZIGDIR!;!PATH!"
:zig_ok
for /f "delims=" %%v in ('zig version') do echo [build] zig %%v
where cargo-zigbuild >nul 2>nul
if not errorlevel 1 exit /b 0
echo [build] chua co cargo-zigbuild -^> cargo install...
cargo install cargo-zigbuild --locked
if errorlevel 1 ( echo [build:loi] cai cargo-zigbuild that bai & exit /b 1 )
exit /b 0

REM ===========================================================================
REM  :pack_deb  (3 goi .deb tu 3 binary musl, bang crate Rust `pack-deb`)
REM ===========================================================================
:pack_deb
echo.
echo [build] === Dong goi .deb ===
echo [build] build pack-deb (host)
cargo build --release -p pack-deb
if errorlevel 1 ( echo [build:loi] build pack-deb that bai & exit /b 1 )
if not exist "%REPO%\target\release\pack-deb.exe" ( echo [build:loi] khong thay pack-deb.exe & exit /b 1 )
set "DEB_RC=0"
for %%A in (amd64 i386 arm64) do (
  set "BINPATH=%DIST%\sezoy-creator-linux-%%A"
  if exist "!BINPATH!" (
    "%REPO%\target\release\pack-deb.exe" --bin "!BINPATH!" --arch %%A --cargo-toml Cargo.toml --out-dir "%DIST%"
    if errorlevel 1 set "DEB_RC=1"
  ) else (
    echo [build:loi] thieu "!BINPATH!" - bo qua deb %%A
    set "DEB_RC=1"
  )
)
exit /b !DEB_RC!

REM ===========================================================================
REM  :build_linux_wsl  (build trong WSL Debian, gom ca .deb)
REM  Host WSL la Debian nhu build_deb.bat cua SEZOY. Binary dich van la
REM  musl TINH (build.sh tu kiem khong co PT_INTERP) nen san pham khong
REM  phu thuoc glibc cua bat ky distro nao — manh hon ca san glibc 2.31.
REM ===========================================================================
:build_linux_wsl
echo.
echo [build] === Linux musl targets (WSL Debian) ===
echo [build] binary dich: musl tinh, khong phu thuoc glibc host
wsl -l -q 2>nul | findstr /I "debian" >nul
if errorlevel 1 (
  echo [build] chua co Debian trong WSL -^> dang cai dat: wsl --install -d Debian
  wsl --install -d Debian
  echo [build] Debian dang duoc cai. Hoan tat khoi tao (dat user/password) roi chay lai build.bat.
  exit /b 1
)
echo [build] Debian co san -^> cai/kiem toolchain trong WSL va build.
for /f "usebackq delims=" %%p in (`wsl -d Debian -u root -- wslpath -a "%REPO%"`) do set "REPO_WSL=%%p"
if not defined REPO_WSL ( echo [build:loi] khong doi duoc thanh duong dan WSL & exit /b 1 )
echo [build] repo trong WSL: !REPO_WSL!
wsl -d Debian -u root -- env RP="!REPO_WSL!" bash -lc "cd \"$RP\" && bash build.sh --dist %DIST%"
exit /b %errorlevel%
