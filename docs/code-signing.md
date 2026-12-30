# Code signing policy

The Windows installers for Doppeldecker 1.2.0 do not have an Authenticode
signature. For a first installation, download the package for your processor
from [GitHub Releases](https://github.com/DanielMuellerIR/Doppeldecker/releases)
and compare its SHA-256 digest with the entry in `SHA256SUMS`.

The built-in updater verifies the downloaded package against the public key
embedded in Doppeldecker before installation. This check is independent of
Windows publisher verification.

## Planned Windows signing

We plan to use [SignPath.io](https://signpath.io/) for free code signing
through the [SignPath Foundation](https://signpath.org/). The Foundation has
not yet approved the project. Its name would appear as the verified publisher
of files signed with its certificate.

[Daniel Müller](https://github.com/DanielMuellerIR) maintains the repository,
reviews external contributions and is responsible for manually approving
signing requests. The [Windows package workflow](../.github/workflows/windows-packages.yml)
builds x64 and ARM64 installers from a selected revision on GitHub-hosted
runners. Its artifacts are for verification only. The workflow does not
publish releases or sign updates.

## Privacy

See the [Doppeldecker privacy policy](https://dm0.de/datenschutz.html#doppeldecker).
Windows and Linux can check GitHub for updates automatically. You can turn
this off in Settings. Doppeldecker does not send telemetry or crash reports
to the maintainer.
