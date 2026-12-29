Name: resolibre
Version: %{appversion}
Release: 1
Summary: ReSolibre desktop music player
License: GPL-3.0-only
URL: https://github.com/Cristianul/ReSolibre
ExclusiveArch: x86_64
Requires: /usr/bin/ffmpeg, /usr/bin/ffprobe, /usr/bin/python3
Recommends: libsmb2.so.7()(64bit), libssh2.so.1()(64bit)

%description
Play music from local storage and network sources with ReSolibre.

%global debug_package %{nil}

%install
cp -a "%{_sourcedir}/usr" "%{buildroot}/"

%files
/usr/bin/resolibre-desktop
/usr/share/applications/resolibre.desktop
/usr/share/icons/hicolor/256x256/apps/resolibre.png
%license /usr/share/licenses/resolibre
