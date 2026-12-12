# Credits

VSI — Virtual Source Installer is developed by Veyra.

## Open-source foundation

VSI contains code derived from **SAI — Split APKs Installer** by Aefyr / polychromaticfox.

Original project:
https://github.com/Aefyr/SAI

SAI was released under the GNU General Public License v3.0. VSI remains distributed under GPLv3 in accordance with that license.

The original SAI authors and project are not responsible for VSI-specific modifications, behavior, bugs, support or releases.

## Other projects and ecosystems

The optional APK runner embeds [RustyDroid](https://github.com/nadabgfccvd/RustyDroid/tree/02ff8a395c3b2959b40a67a1a0f74e2aa8a64633). VSI builds its DEX interpreter and renderer for Android and runs each guest in an isolated service. The Android port accepts legacy resource table headers, measures the worker thread stack on Android, supports basic table rows during XML inflation and TextView.append(CharSequence), and handles the standard System GC hint. The native source, pinned dependencies and rebuild script are in `runner/`. The APK includes the license notices and DejaVu font credits under `assets/licenses/RustyDroid/`.

VSI also integrates with or references technologies from the Android open-source ecosystem, including Android PackageInstaller, Shizuku and Xposed-compatible runtimes such as LSPosed / Vector.

VSI verifies APK signatures with Android's Apache 2.0 licensed [apksig library](https://android.googlesource.com/platform/tools/apksig/).

See the repository history and source files for additional component-specific attribution where applicable.
