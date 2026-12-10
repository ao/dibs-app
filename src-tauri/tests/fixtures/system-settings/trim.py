#!/usr/bin/env python3
"""Make a trimmed copy of this Mac's System Settings panes for `tests/settings_panes_*.rs`.

Reads the real files read-only, keeps only the keys `settings_panes::catalogue` reads and one to
four anchors per pane (so Apple's text stays out of the repository beyond what a test names), and
writes `<macOS version>/` beside this script. Run it on another macOS to add that version's
fixtures:  python3 -I trim.py
"""
import os, plistlib, platform, shutil, sys

HERE = os.path.dirname(os.path.abspath(__file__))
EXT = "/System/Library/ExtensionKit/Extensions"
SETTINGS = "/System/Applications/System Settings.app/Contents"
LANGS = ["en", "de"]

# appex folder -> anchors kept (None: no searchTerms), extra Localizable keys kept.
PANES = {
    f"{EXT}/DisplaysExt.appex": (["displaysSection", "nightShiftSection", "ambienceSection", "resolutionSection"], []),
    f"{EXT}/SecurityPrivacyExtension.appex": (["Privacy_AllFiles", "Privacy_ScreenCapture", "Privacy_Automation",
                                                "Privacy_Accessibility", "Privacy_ListenEvent", "Privacy_SystemServices", "Privacy_AppBundles", "FileVault"], None),
    f"{EXT}/Wi-Fi.appex": (None, []),
    f"{EXT}/Network.appex": (["TCP/IP", "VPN on Demand", "Advanced VPN"], []),
    f"{EXT}/ScreenTimePreferencesExtension.appex": (["path=downtime"], []),
    f"{EXT}/PowerPreferences.appex": (None, ["BATTERY_PREF_TITLE", "ENERGY_SAVER_PREF_TITLE"]),
    f"{EXT}/Touch ID & Password.appex": (None, []),
    f"{EXT}/CDs & DVDs Settings Extension.appex": (None, []),
    f"{EXT}/GameControllerMacSettings.appex": (None, []),
    f"{EXT}/ClassroomSettings.appex": (None, []),
    f"{EXT}/LoginItems.appex": (None, []),
    f"{EXT}/HomePrivacySettingsExtension.appex": (None, []),
    f"{EXT}/AccessibilitySettingsWidgetExtension.appex": (None, []),
    f"{EXT}/HeadphoneSettingsExtension.appex": (None, []),
    f"{EXT}/TrackpadExtension.appex": (None, []),
    f"{EXT}/MouseExtension.appex": (None, []),
    f"{EXT}/LockScreen.appex": (None, []),
    f"{EXT}/AccessibilitySettingsExtension.appex": (["AX_ENHANCE_CONTRAST", "AX_ANIMATED_IMAGES", "AX_DWELL_AUTO_REVERT",
                                                     "AX_SWITCH_AUTOSCAN", "display"], []),
    f"{SETTINGS}/PlugIns/GeneralSettings.appex": (None, []),
    "/System/Cryptexes/App/System/Library/CoreServices/PasswordsSettingsExtension.appex": (None, []),
}
SA_KEYS = ["allowsXAppleSystemPreferencesURLScheme", "searchTermsFileName", "representations", "providesAvailabilityCheck",
           "hasPersonalities", "hosted_bundles", "alt_name", "url_alias", "requiresAppleIDSignIn", "legacyBundleIdentifier"]
INFO_KEYS = ["CFBundleIdentifier", "CFBundleDisplayName", "CFBundleName", "CFBundleDevelopmentRegion"]
PRIVACY = "SecurityPrivacyExtension.appex"


def load(p):
    with open(p, "rb") as f:
        return plistlib.load(f)


def dump(value, path, fmt=plistlib.FMT_XML):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        plistlib.dump(value, f, fmt=fmt, sort_keys=False)


def trim_info(info):
    out = {k: info[k] for k in INFO_KEYS if k in info}
    ex = info.get("EXAppExtensionAttributes") or {}
    sa = ex.get("SettingsExtensionAttributes") or {}
    out["EXAppExtensionAttributes"] = {"EXExtensionPointIdentifier": ex.get("EXExtensionPointIdentifier", ""),
                                       "SettingsExtensionAttributes": {k: sa[k] for k in SA_KEYS if k in sa}}
    return out, sa


def table(src, keys):
    t = load(src)
    return {lang: {k: t[lang][k] for k in keys if k in t.get(lang, {})} for lang in LANGS if lang in t}


def main(dest):
    for src, (anchors, extra) in PANES.items():
        if not os.path.isdir(src):
            print("absent:", src); continue
        if src.startswith("/System/Cryptexes"):
            out = os.path.join(dest, "cryptex", os.path.basename(src))
        elif src.startswith(SETTINGS):
            out = os.path.join(dest, "SystemSettings.app/Contents/PlugIns", os.path.basename(src))
        else:
            out = os.path.join(dest, "Extensions", os.path.basename(src))
        info, sa = trim_info(load(f"{src}/Contents/Info.plist"))
        dump(info, f"{out}/Contents/Info.plist")
        res = f"{src}/Contents/Resources"
        if os.path.exists(f"{res}/InfoPlist.loctable"):
            dump(table(f"{res}/InfoPlist.loctable", ["CFBundleDisplayName", "CFBundleName"]), f"{out}/Contents/Resources/InfoPlist.loctable")
        for lang in LANGS:
            strings = f"{res}/{lang}.lproj/InfoPlist.strings"
            if os.path.exists(strings):  # binary on macOS 26, kept binary
                s = load(strings)
                dump({k: s[k] for k in ["CFBundleDisplayName", "CFBundleName"] if k in s}, f"{out}/Contents/Resources/{lang}.lproj/InfoPlist.strings", plistlib.FMT_BINARY)
        names = set(extra or [])
        for rep in sa.get("representations") or []:
            if "sidebar-name" in rep:
                names.add(rep["sidebar-name"])
        st = sa.get("searchTermsFileName")
        kept_anchors = []
        if st:
            for lang in LANGS:
                f = f"{res}/{lang}.lproj/{st}.searchTerms"
                if not os.path.exists(f):
                    continue
                terms = load(f)
                keep = anchors if anchors is not None else list(terms)[:3]
                trimmed = {}
                for a in keep:
                    if a in terms:
                        group = terms[a]
                        trimmed[a] = {"localizableStrings": [{"title": s.get("title", ""), "index": s.get("index", "")}
                                                             for s in group.get("localizableStrings", [])[:2]]}
                dump(trimmed, f"{out}/Contents/Resources/{lang}.lproj/{st}.searchTerms")
                kept_anchors = list(trimmed)
        if os.path.basename(src) == PRIVACY:
            tcc = [e for e in load(f"{res}/TCCServiceList.plist") if e.get("revealElementKeyName") in kept_anchors]
            dump([{k: e[k] for k in ["revealElementKeyName", "serviceName"] if k in e} for e in tcc], f"{out}/Contents/Resources/TCCServiceList.plist")
            import re
            for a in kept_anchors:
                if a.startswith("Privacy_"):
                    names.add(re.sub(r"(?<=[a-z])(?=[A-Z])", "_", a[8:]).upper())
            names.update(e["serviceName"] for e in tcc)
        if names and os.path.exists(f"{res}/Localizable.loctable"):
            dump(table(f"{res}/Localizable.loctable", sorted(names)), f"{out}/Contents/Resources/Localizable.loctable")
        for lang in LANGS:  # the .lproj folders a pane has, as the language choice reads them
            os.makedirs(f"{out}/Contents/Resources/{lang}.lproj", exist_ok=True)
    # The appexlist into the cryptex, relative to the extensions root.
    dump({"AppExtensions": {"../cryptex/PasswordsSettingsExtension.appex": {}}}, os.path.join(dest, "Extensions/PasswordsSettingsExtension.appexlist"))
    # The sidebars and System Settings' own name.
    for name in ["Sidebar.plist", "Sidebar124.plist"]:
        shutil.copyfile(f"{SETTINGS}/Resources/{name}", os.path.join(dest, "SystemSettings.app/Contents/Resources", name)) if os.makedirs(os.path.join(dest, "SystemSettings.app/Contents/Resources"), exist_ok=True) is None else None
    dump(table(f"{SETTINGS}/Resources/InfoPlist.loctable", ["CFBundleName"]), os.path.join(dest, "SystemSettings.app/Contents/Resources/InfoPlist.loctable"))
    # A third-party pane with a binary Info.plist, and a malformed pane.
    dump({"CFBundleIdentifier": "com.example.Fixture.prefpane", "CFBundleName": "FixturePane", "NSPrefPaneIconLabel": "Fixture Pane"},
         os.path.join(dest, "PreferencePanes/Fixture.prefPane/Contents/Info.plist"), plistlib.FMT_BINARY)
    os.makedirs(os.path.join(dest, "Extensions/Broken.appex/Contents"), exist_ok=True)
    with open(os.path.join(dest, "Extensions/Broken.appex/Contents/Info.plist"), "w") as f:
        f.write("<?xml version=\"1.0\"?><plist><dict><key>CFBundleIdentifier</key><string>com.example.broken")


if __name__ == "__main__":
    version = platform.mac_ver()[0]
    dest = os.path.join(HERE, version)
    if os.path.exists(dest):
        sys.exit(f"{dest} exists; remove it to remake it")
    main(dest)
    print("wrote", dest)
