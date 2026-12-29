# Independent development package review

Reviewed packaging at `6afa6e9` for Windows x64 and macOS arm64. The three
archived CI builds below predate that revision. Checks used local copies,
the corresponding Git objects and cached registry archives. No downloaded
program or installer was run during this review.

| Run | Target | Git | Registry crates | Other SBOM dependencies | Notice bytes |
|---|---|---|---:|---:|---:|
| [52626187413](https://github.com/folzy1092/Oblique/actions/runs/52626187413) | Windows x64 | `9b44c9a` | 315 | 5 | 3,428,640 |
| [52627987415](https://github.com/folzy1092/Oblique/actions/runs/52627987415) | Windows x64 | `a87e5a8` | 322 | 6 | 3,508,388 |
| [52627059511](https://github.com/folzy1092/Oblique/actions/runs/52627059511) | macOS arm64 | `b418913` | 325 | 5 | 3,422,430 |

All three Git source tar streams reproduced byte for byte before compression.
The old Windows archives used CRLF. From `6c2db4e` the checkout and Cargo.lock
use LF, with upstream license bytes preserved. The offline tests exercise
both auto-CRLF settings. Native executables and installers have separate
toolchain, timestamp and signing inputs. Byte-identical rebuilds remain unproven.

## P1 findings addressed

The verifier accepted incomplete embedded provenance and unexpected files
inside an application ZIP. It checked for nonempty legal documents and
matching SBOM copies without tying them to the build sources. The verifier
now checks the exact file inventory, rejects links, binds both manifest
copies to the expected Git identity and platform, and compares documents
with the source archive. It checks declared registry names, versions, source
URLs, hashes and notice headings against the SBOM and lockfile. It also
compares the Mac bundle resource map with the actual ZIP contents.
Run `python qa/packaging_tests.py` for synthetic regression cases.

The three downloads passed those checks. As a separate audit, reconstructing
the registry entries with `packaging/notices.py` from 364 distinct cached
crates reproduced every registry component and the complete notice files.
All 605 registry archives in the reviewed workspace lock matched their
checksums. The workspace lock also covers platforms outside the distribution
scope. The app-specific SBOM covers Cargo compiler artifacts, including build
dependencies. A matching inventory alone cannot prove which code was linked.

## Release blockers

* **P0, package origin.** Production signing and authenticated update delivery
  remain blocked. Obtain the expected ZIP digest and full commit from a
  trusted Actions run independently of each download. The verifier inspects
  MSI and DMG container headers. Installer contents and lifecycle need native
  tests on the exact release build. Keep production distribution disabled.
* Both Windows PE files were AMD64 without embedded Authenticode. The thin
  arm64 Mac executable had the ad-hoc CodeDirectory flag and a matching
  bundle resource inventory. Only native `codesign` verifies the complete
  local seal. Owner signing, Apple notarization, Gatekeeper acceptance and
  physical M5 testing remain open.
* **P1, legal review.** The Mac SBOM flagged ten Apple SDK binding packages
  and `dispatch 0.2.0`. The latter supplies an MIT declaration and lacks a
  project license text. The included SPDX template is a reference. Resolve
  [both questions](../PACKAGING.md#license-evidence), confirm obligations
  for the complete distribution and provide corresponding source before
  publication. No automated check provides legal clearance.
