%global debug_package %{nil}
%global _source_date_epoch_from_changelog 0
%global ext_uuid askoala@askoala.lonestack.com

Name:           askoala
Version:        %{_askoala_version}
Release:        1%{?dist}
Summary:        Raycast-style launcher for GNOME Wayland built with Rust and GPUI
License:        MIT
URL:            https://github.com/lonisletend/askoala

Requires:       bubblewrap
Requires:       libxkbcommon
Requires:       libxkbcommon-x11
Requires:       mesa-libEGL
Requires:       wayland-libs-client

%description
Askoala is a fast, Raycast-style desktop launcher for GNOME Wayland with app
search (including Pinyin), inline calculator & unit converter, text and image
clipboard history, quicklinks, built-in multi-protocol AI chat & translation,
custom themes, and sandboxed external plugins.

%install
install -D -m 0755 %{_askoala_bin} %{buildroot}%{_bindir}/askoala
install -D -m 0644 %{_askoala_src}/packaging/systemd/askoala.service \
    %{buildroot}%{_userunitdir}/askoala.service
install -D -m 0644 %{_askoala_src}/packaging/dbus/com.lonestack.askoala.App.service \
    %{buildroot}%{_datadir}/dbus-1/services/com.lonestack.askoala.App.service
install -D -m 0644 %{_askoala_src}/extensions/gnome/extension.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/%{ext_uuid}/extension.js
install -D -m 0644 %{_askoala_src}/extensions/gnome/metadata.json \
    %{buildroot}%{_datadir}/gnome-shell/extensions/%{ext_uuid}/metadata.json
install -D -m 0644 %{_askoala_src}/LICENSE \
    %{buildroot}%{_licensedir}/%{name}/LICENSE

%files
%license %{_licensedir}/%{name}/LICENSE
%{_bindir}/askoala
%{_userunitdir}/askoala.service
%{_datadir}/dbus-1/services/com.lonestack.askoala.App.service
%dir %{_datadir}/gnome-shell/extensions/%{ext_uuid}
%{_datadir}/gnome-shell/extensions/%{ext_uuid}/extension.js
%{_datadir}/gnome-shell/extensions/%{ext_uuid}/metadata.json

%post
echo "Askoala installed. Enable the GNOME extension with:"
echo "  gnome-extensions enable %{ext_uuid}"
echo "Log out and back in once after installing or upgrading the GNOME extension."
