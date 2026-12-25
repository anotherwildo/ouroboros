@rem Builds and registers Steinberg's sample ASIO driver, for the test builds: it makes test
@rem tones and needs no hardware. Expects their SDK (github.com/audiosdk/asio) in sdk\
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath`) do call "%%i\VC\Auxiliary\Build\vcvars64.bat"
cd sdk\driver\asiosample
(echo LIBRARY ASIOSample& echo EXPORTS& echo DllGetClassObject PRIVATE& echo DllCanUnloadNow PRIVATE& echo DllRegisterServer PRIVATE& echo DllUnregisterServer PRIVATE) > sample.def
rem its test tones go by the order the inputs are opened in: go by the input's number instead,
rem so the tests can tell which one they got (odd ones a sine, even ones a louder saw)
powershell -NoProfile -Command "$s = Get-Content asiosmpl.cpp -Raw; if (-not $s.Contains('(i & 1) && sawTooth')) { exit 1 }; $s.Replace('(i & 1) && sawTooth','(inMap[i] & 1) && sawTooth') | Set-Content asiosmpl.cpp"
if errorlevel 1 exit /b 1
rem a second one that runs at 48 kHz instead of 44.1, as "ASIO Sample 48"
powershell -NoProfile -Command "(Get-Content asiosmpl.cpp -Raw).Replace('0x188135e1','0x188135e2').Replace('ASIOSample.dll','ASIOSample48.dll').Replace('\"ASIO Sample Driver\"','\"ASIO Sample 48 Driver\"').Replace('\"ASIO Sample\"','\"ASIO Sample 48\"').Replace('sampleRate = 44100.;','sampleRate = 48000.;') | Set-Content asiosmpl48.cpp; (Get-Content sample.def).Replace('ASIOSample','ASIOSample48') | Set-Content sample48.def"
call :build asiosmpl.cpp sample.def ASIOSample.dll || exit /b 1
call :build asiosmpl48.cpp sample48.def ASIOSample48.dll || exit /b 1
reg query HKLM\SOFTWARE\ASIO /s
exit /b 0

:build
cl /nologo /LD /EHsc /MT /permissive /w /D WIN32 /D _WINDOWS /D _CRT_SECURE_NO_DEPRECATE /I ..\..\common /I . %1 wintimer.cpp ..\..\common\combase.cpp ..\..\common\dllentry.cpp ..\..\common\register.cpp /Fe:%3 /link /DEF:%2 winmm.lib ole32.lib user32.lib advapi32.lib uuid.lib
if errorlevel 1 exit /b 1
regsvr32 /s %3
exit /b %errorlevel%
