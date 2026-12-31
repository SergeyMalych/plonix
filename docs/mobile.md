# Mobile

Testing a mobile app starts with the same chores every time: a device you can root, its traffic through your proxy, your certificate trusted where the app looks for it, and certificate pinning out of the way. The **Mobile** screen does all of it with one button, then helps you look at the app itself: its checks, its files and its log.

Mobile is a tool from the [Market](market.md) (under **Tools**). Install it and its screen appears under **More tools**. Remove it in the Market to hide it. Use it on apps you are allowed to test.

## Android

### Set up once

Press **Set up Android**. Plonix lists what it downloads from Google and shows Google's licence; **Accept and download** fetches, into Plonix's own folder:

- the Android platform tools (`adb`),
- the Android emulator,
- a Google APIs test phone running Android 14, for this computer's processor (Apple silicon or Intel/AMD). Google APIs images let `adb` run as root.

That is about 2 GB, once. Each download is checked against the checksum in Google's list. No Android Studio, Java or command line needed. Plonix writes the virtual phone itself (`Plonix`, in `~/.plonix/tools/android/avd`), so it never touches devices you made elsewhere.

On Windows the emulator needs the Windows Hypervisor Platform switched on (Windows Features). On a Mac and on Linux it works as it comes.

### Start

Press **Start emulator**. Its window opens and Plonix gets it ready, one step at a time:

| Step | What Plonix does |
| --- | --- |
| Root | `adb root` |
| Traffic through Plonix | `adb reverse` makes Plonix's proxy port on the phone reach Plonix on this computer, and the phone's proxy points at it |
| Plonix certificate trusted | Adds the Plonix certificate to the phone's **system** certificates, where apps look (they ignore certificates a user adds). Android 14 keeps them in a system module; Plonix covers that too. Nothing on the phone's disk changes: a restart takes it away, and Start puts it back |
| Frida ready | Copies [Frida](https://github.com/frida/frida)'s `frida-inject` onto the phone (downloaded once, about 25–46 MB, checked against a pinned SHA-256) |

**Get it ready** runs the steps again on the device you picked. **Send through Plonix** and **Stop** switch only the proxy. **Shut down** stops the emulator.

### A phone on USB

Plug in an Android phone with USB debugging on and allow this computer on the phone. It shows up in the device list. On a rooted phone (`su`, as Magisk gives) every step works the same. On a phone that is not rooted only the traffic goes through Plonix; apps for Android 7 and later will not trust the certificate, so use the emulator for HTTPS.

### The app under test

**Install app…** takes an `.apk`, or a split APK bundle (`.apks`, `.xapk`, `.apkm`). The app list shows the apps you installed, with a green dot while one runs.

**Open with Frida** starts the app with Plonix's script inside it:

- **Pinning off**: pins in the app's network security config, Android's trust check (also when the app trusts only its own certificates), OkHttp's `CertificatePinner`, trust managers the app brings itself, TrustKit, and certificate errors in web pages inside the app.
- **Hide root**: root files and `su` look absent, the build looks like a release, and RootBeer says the device is not rooted.

Both are on by default; untick them above the list. The **Frida** tab says which checks the app actually used and for which hosts, and **Stop Frida** takes the hooks out. Apps built with Flutter make their own connections, ignore the proxy and the certificate store, and the Frida tab says so.

Click an app for its tabs:

- **Checks**, read from the manifest in its APK: debuggable, backups allowed, plain HTTP allowed, its own network security config, components other apps can start without a permission (content providers especially), links it opens (each with **Open**, to send it a changed link the way a web page could), its permissions and how old an Android it runs on. With root it also looks at the data: settings files that mention passwords or tokens, files any app can read, and files on shared storage.
- **Files**: everything in its private folders and on shared storage. Databases open as tables (secret-looking columns marked), settings and text as text, anything else as hex.
- **Log**: its log lines while it runs, or lines that name it.

The **⋯** menu stops the app, clears its data or uninstalls it.

## iPhone

On a Mac with Xcode (and an iOS runtime from Xcode › Settings › Components), the **iPhone** tab does the same for the iOS Simulator:

- **Start simulator** starts a `Plonix iPhone` (made from the newest iOS runtime the first time) and trusts the Plonix certificate in it.
- **Send through Plonix**: the Simulator uses the Mac's own network settings, so this sets the Mac's web proxy (one admin prompt if macOS asks for it). Your Mac's own browsing goes through Plonix too until you press **Stop**, which puts the old settings back.
- **Install app…** takes a simulator build: an `.ipa` or a zipped `.app`.
- **Open with Frida** switches certificate pinning off: the trust evaluation in Security and the TLS verify callback in Network.framework, which URLSession, Alamofire, AFNetworking and TrustKit all end in. If macOS does not let Frida reach the app as you, it asks for admin rights.
- **Checks** reads its Info.plist and entitlements: App Transport Security switched off or relaxed for some hosts, the link schemes it opens, debug builds, and secrets in its settings files. **Files** opens its data folder; **Log** reads its log.

What the Simulator cannot do: run App Store apps or builds made for real iPhones. They are built for another kind of device and encrypted, and Plonix refuses them with an explanation. Ask the app's developers for a simulator build (in Xcode: build for "Any iOS Simulator Device" and zip the `.app`).

## A real phone over Wi-Fi

Any phone can send its traffic through Plonix:

1. In Settings › Proxy, set the listen address to `0.0.0.0` so phones on your network can reach Plonix.
2. Set the phone's Wi-Fi proxy to this computer's address and Plonix's port.
3. Open `http://plonix/` on the phone and install the certificate. On an iPhone, also turn it on in Settings › General › About › Certificate Trust Settings.

Apps that pin certificates still refuse it on a real phone; Frida there needs a jailbroken iPhone or a rooted Android phone.

## Claude and the command line

Claude Code can read what the screen shows through MCP tools: `list_mobile_devices`, `list_mobile_apps`, `mobile_app_checks`, `mobile_app_log` and `mobile_frida`. Switch them off in Settings › AI agents (**Mobile devices and apps**). Installing, starting and changing devices stays yours.

## Credits

Plonix uses [Frida](https://frida.re) by Ole André Vadla Ravnås (wxWindows Library Licence) and its Java bridge (LGPL 2.0 with the wxWindows exception), and Google's Android SDK tools under Google's licence, which Plonix shows before downloading them. The scripts Plonix runs inside an app are built from `scripts/mobile-agent/`.
