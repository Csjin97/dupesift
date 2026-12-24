#!/usr/bin/env python3
"""Generate app/static/third-party-notices.txt — the THIRD-PARTY attribution
shown in the app's 라이선스 tab and shipped with the installer.

Lives under app/static/ (a plain static asset, fetched lazily by the licenses
page) rather than app/src/lib/ so its ~650KB doesn't get bundled into the
licenses route's JS chunk.

dupesift 소스는 MIT로 공개한다.
FFmpeg 고지는 vendor/ffmpeg/THIRD-PARTY-FFMPEG-{platform}.txt에 생성한다.

Regenerate (run from repo root, both tools one-time installable):
    cargo install cargo-bundle-licenses          # once
    cargo bundle-licenses --format json --output target/rust-licenses.json
    npx --yes license-checker --start app --production --json --out target/npm-licenses.json
    python scripts/gen-third-party-notices.py

Inputs are read as UTF-8; the output is written UTF-8 (this machine's default
console codec is cp949, so explicit encodings are mandatory).
"""
import hashlib
import io
import json
import os
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST_JSON = os.path.join(ROOT, "target", "rust-licenses.json")
NPM_JSON = os.path.join(ROOT, "target", "npm-licenses.json")
OUT = os.path.join(ROOT, "app", "static", "third-party-notices.txt")
CARGO_LOCK = os.path.join(ROOT, "Cargo.lock")
NPM_LOCK = os.path.join(ROOT, "app", "package-lock.json")
FFMPEG_MANIFEST = os.path.join(ROOT, "vendor", "ffmpeg", "MANIFEST.toml")
MODELS_MANIFEST = os.path.join(ROOT, "vendor", "models", "MANIFEST.toml")
ORT_MANIFEST = os.path.join(ROOT, "vendor", "onnxruntime", "MANIFEST.toml")
PRECISE_NOTICE = os.path.join(ROOT, "vendor", "models", "THIRD-PARTY-PRECISE-SCAN.txt")

APACHE_2_0_TEXT = """Apache License
Version 2.0, January 2004
http://www.apache.org/licenses/

TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

1. Definitions.

"License" shall mean the terms and conditions for use, reproduction, and
distribution as defined by Sections 1 through 9 of this document.

"Licensor" shall mean the copyright owner or entity authorized by the copyright
owner that is granting the License.

"Legal Entity" shall mean the union of the acting entity and all other entities
that control, are controlled by, or are under common control with that entity.
For the purposes of this definition, "control" means (i) the power, direct or
indirect, to cause the direction or management of such entity, whether by
contract or otherwise, or (ii) ownership of fifty percent (50%) or more of the
outstanding shares, or (iii) beneficial ownership of such entity.

"You" (or "Your") shall mean an individual or Legal Entity exercising
permissions granted by this License.

"Source" form shall mean the preferred form for making modifications, including
but not limited to software source code, documentation source, and configuration
files.

"Object" form shall mean any form resulting from mechanical transformation or
translation of a Source form, including but not limited to compiled object code,
generated documentation, and conversions to other media types.

"Work" shall mean the work of authorship, whether in Source or Object form, made
available under the License, as indicated by a copyright notice that is included
in or attached to the work (an example is provided in the Appendix below).

"Derivative Works" shall mean any work, whether in Source or Object form, that
is based on (or derived from) the Work and for which the editorial revisions,
annotations, elaborations, or other modifications represent, as a whole, an
original work of authorship. For the purposes of this License, Derivative Works
shall not include works that remain separable from, or merely link (or bind by
name) to the interfaces of, the Work and Derivative Works thereof.

"Contribution" shall mean any work of authorship, including the original version
of the Work and any modifications or additions to that Work or Derivative Works
thereof, that is intentionally submitted to Licensor for inclusion in the Work
by the copyright owner or by an individual or Legal Entity authorized to submit
on behalf of the copyright owner. For the purposes of this definition,
"submitted" means any form of electronic, verbal, or written communication sent
to the Licensor or its representatives, including but not limited to
communication on electronic mailing lists, source code control systems, and
issue tracking systems that are managed by, or on behalf of, the Licensor for
the purpose of discussing and improving the Work, but excluding communication
that is conspicuously marked or otherwise designated in writing by the copyright
owner as "Not a Contribution."

"Contributor" shall mean Licensor and any individual or Legal Entity on behalf
of whom a Contribution has been received by Licensor and subsequently
incorporated within the Work.

2. Grant of Copyright License. Subject to the terms and conditions of this
License, each Contributor hereby grants to You a perpetual, worldwide,
non-exclusive, no-charge, royalty-free, irrevocable copyright license to
reproduce, prepare Derivative Works of, publicly display, publicly perform,
sublicense, and distribute the Work and such Derivative Works in Source or
Object form.

3. Grant of Patent License. Subject to the terms and conditions of this
License, each Contributor hereby grants to You a perpetual, worldwide,
non-exclusive, no-charge, royalty-free, irrevocable (except as stated in this
section) patent license to make, have made, use, offer to sell, sell, import,
and otherwise transfer the Work, where such license applies only to those patent
claims licensable by such Contributor that are necessarily infringed by their
Contribution(s) alone or by combination of their Contribution(s) with the Work
to which such Contribution(s) was submitted. If You institute patent litigation
against any entity (including a cross-claim or counterclaim in a lawsuit)
alleging that the Work or a Contribution incorporated within the Work
constitutes direct or contributory patent infringement, then any patent licenses
granted to You under this License for that Work shall terminate as of the date
such litigation is filed.

4. Redistribution. You may reproduce and distribute copies of the Work or
Derivative Works thereof in any medium, with or without modifications, and in
Source or Object form, provided that You meet the following conditions:

(a) You must give any other recipients of the Work or Derivative Works a copy of
    this License; and
(b) You must cause any modified files to carry prominent notices stating that
    You changed the files; and
(c) You must retain, in the Source form of any Derivative Works that You
    distribute, all copyright, patent, trademark, and attribution notices from
    the Source form of the Work, excluding those notices that do not pertain to
    any part of the Derivative Works; and
(d) If the Work includes a "NOTICE" text file as part of its distribution, then
    any Derivative Works that You distribute must include a readable copy of the
    attribution notices contained within such NOTICE file, excluding those
    notices that do not pertain to any part of the Derivative Works, in at least
    one of the following places: within a NOTICE text file distributed as part
    of the Derivative Works; within the Source form or documentation, if
    provided along with the Derivative Works; or, within a display generated by
    the Derivative Works, if and wherever such third-party notices normally
    appear. The contents of the NOTICE file are for informational purposes only
    and do not modify the License. You may add Your own attribution notices
    within Derivative Works that You distribute, alongside or as an addendum to
    the NOTICE text from the Work, provided that such additional attribution
    notices cannot be construed as modifying the License.

You may add Your own copyright statement to Your modifications and may provide
additional or different license terms and conditions for use, reproduction, or
distribution of Your modifications, or for any such Derivative Works as a whole,
provided Your use, reproduction, and distribution of the Work otherwise complies
with the conditions stated in this License.

5. Submission of Contributions. Unless You explicitly state otherwise, any
Contribution intentionally submitted for inclusion in the Work by You to the
Licensor shall be under the terms and conditions of this License, without any
additional terms or conditions. Notwithstanding the above, nothing herein shall
supersede or modify the terms of any separate license agreement you may have
executed with Licensor regarding such Contributions.

6. Trademarks. This License does not grant permission to use the trade names,
trademarks, service marks, or product names of the Licensor, except as required
for reasonable and customary use in describing the origin of the Work and
reproducing the content of the NOTICE file.

7. Disclaimer of Warranty. Unless required by applicable law or agreed to in
writing, Licensor provides the Work (and each Contributor provides its
Contributions) on an "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
KIND, either express or implied, including, without limitation, any warranties
or conditions of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
PARTICULAR PURPOSE. You are solely responsible for determining the
appropriateness of using or redistributing the Work and assume any risks
associated with Your exercise of permissions under this License.

8. Limitation of Liability. In no event and under no legal theory, whether in
tort (including negligence), contract, or otherwise, unless required by
applicable law (such as deliberate and grossly negligent acts) or agreed to in
writing, shall any Contributor be liable to You for damages, including any
direct, indirect, special, incidental, or consequential damages of any character
arising as a result of this License or out of the use or inability to use the
Work (including but not limited to damages for loss of goodwill, work stoppage,
computer failure or malfunction, or any and all other commercial damages or
losses), even if such Contributor has been advised of the possibility of such
damages.

9. Accepting Warranty or Additional Liability. While redistributing the Work or
Derivative Works thereof, You may choose to offer, and charge a fee for,
acceptance of support, warranty, indemnity, or other liability obligations
and/or rights consistent with this License. However, in accepting such
obligations, You may act only on Your own behalf and on Your sole responsibility,
not on behalf of any other Contributor, and only if You agree to indemnify,
defend, and hold each Contributor harmless for any liability incurred by, or
claims asserted against, such Contributor by reason of your accepting any such
warranty or additional liability.

END OF TERMS AND CONDITIONS
"""

MIT_TEXT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""


def sha256(path):
    with open(path, "rb") as source:
        normalized = source.read().replace(b"\r\n", b"\n").replace(b"\r", b"\n")
    return hashlib.sha256(normalized).hexdigest()


def npm_production_sha256(path):
    # The notices list production npm packages only (license-checker --production), so a dev-only lock change
    # (Dependabot bumping jsdom) must not make them stale. Keep in sync with verify-third-party-notices.mjs.
    packages = json.load(open(path, encoding="utf-8"))["packages"]
    lines = sorted(
        f"{key}@{info.get('version', '')}\n"
        for key, info in packages.items()
        if key and not info.get("dev") and not info.get("devOptional")
    )
    return hashlib.sha256("".join(lines).encode("utf-8")).hexdigest()

entries = []

rust = json.load(open(RUST_JSON, encoding="utf-8"))
for lib in rust["third_party_libraries"]:
    texts = [
        ((l.get("license") or "?"), (l.get("text") or "").strip())
        for l in lib.get("licenses", [])
    ]
    entries.append(
        (
            "crate",
            lib["package_name"],
            lib.get("package_version", ""),
            lib.get("license", "") or "",
            texts,
        )
    )

npm = json.load(open(NPM_JSON, encoding="utf-8"))
for key, info in npm.items():
    name, _, ver = key.rpartition("@")  # scoped names keep their leading '@'
    if name in ("dupesift-ui", ""):  # our own app package — not third-party
        continue
    lic = info.get("licenses", "")
    lic = lic if isinstance(lic, str) else " / ".join(lic)
    text = ""
    lf = info.get("licenseFile")
    if lf and os.path.isfile(lf):
        try:
            text = open(lf, encoding="utf-8", errors="replace").read().strip()
        except OSError:
            text = ""
    entries.append(("npm", name, ver, lic, [(lic, text)]))

# The license JSON inputs are generated separately and can outlive a lock change. Writing fresh lock hashes over
# stale package lists would make stale notices pass verification, so refuse inputs the locks no longer contain.
with open(CARGO_LOCK, "rb") as lock_file:
    locked = {("crate", p["name"], p["version"]) for p in tomllib.load(lock_file).get("package", [])}
npm_packages = json.load(open(NPM_LOCK, encoding="utf-8"))["packages"]
locked |= {
    ("npm", key.rpartition("node_modules/")[2], info.get("version", ""))
    for key, info in npm_packages.items()
    if key.startswith("node_modules/") or "/node_modules/" in key
}
stale = sorted((eco, name, ver) for eco, name, ver, _expr, _texts in entries if (eco, name, ver) not in locked)
if stale:
    raise SystemExit(
        f"stale license inputs: {len(stale)} packages not in the locks (first: {stale[:3]}). "
        "Regenerate target/rust-licenses.json and target/npm-licenses.json (commands in this file's docstring)."
    )

groups = {}
for eco, name, ver, _expr, texts in entries:
    for lic_id, text in texts:
        if not text:
            continue
        g = groups.setdefault(text, {"id": lic_id, "pkgs": set()})
        g["pkgs"].add((eco, name, ver))

flat = sorted({(eco, name, ver, expr) for eco, name, ver, expr, _ in entries})
n_crate = sum(1 for e in flat if e[0] == "crate")
n_npm = sum(1 for e in flat if e[0] == "npm")

buf = io.StringIO()
w = buf.write
bar = "=" * 76
w("dupesift — 제3자 라이선스 고지 (THIRD-PARTY NOTICES)\n" + bar + "\n\n")
w(f"Source-Lock-SHA256: Cargo.lock={sha256(CARGO_LOCK)}\n")
w(f"Source-Lock-SHA256: app/package-lock.json(production)={npm_production_sha256(NPM_LOCK)}\n")
w(f"Source-Manifest-SHA256: vendor/ffmpeg/MANIFEST.toml={sha256(FFMPEG_MANIFEST)}\n")
w(f"Source-Manifest-SHA256: vendor/models/MANIFEST.toml={sha256(MODELS_MANIFEST)}\n")
w(f"Source-Manifest-SHA256: vendor/onnxruntime/MANIFEST.toml={sha256(ORT_MANIFEST)}\n\n")
w("dupesift 본체는 MIT 라이선스입니다.\n")
w("아래는 dupesift이 사용하는 제3자 구성요소의 저작권·라이선스 고지입니다(출처 표기\n")
w("의무 충족용 — dupesift 소스 공개와 무관). scripts/gen-third-party-notices.py로 자동\n")
w("생성합니다(cargo-bundle-licenses + license-checker).\n\n")

w("-" * 76 + "\n번들 런타임 / 설치 시 취득되는 구성요소\n" + "-" * 76 + "\n")
w(
    "FFmpeg (ffmpeg / ffprobe, Windows 공유 libav: avcodec·avformat·avutil·swscale·\n"
    "  swresample) — LGPL-2.1+. GPL 컴포넌트(x264/x265 등)는 포함하지 않습니다\n"
    "  (--enable-gpl 미사용).\n"
    "  · dupesift 본체는 libav를 링크하지 않고 ffmpeg/ffprobe를 별도 프로세스로 호출합니다.\n"
    "    동봉한 FFmpeg는 같은 LGPL 빌드의 다른 버전으로 교체할 수 있습니다.\n"
    "  정확한 빌드·대응 소스·LGPL 전문: THIRD-PARTY-FFMPEG.txt\n"
)
w(
    "정밀 검사 학생 모델 (student_medium256_ep30_v1, ONNX FP32) — Apache-2.0. 정밀 검사(precise scan)에서만 쓴다.\n"
    "  기반 백본: MobileNetV4-Conv-Medium (timm/mobilenetv4_conv_medium.e500_r256_in1k, pytorch-image-models) — Apache-2.0.\n"
    "  변경 사항: 512차원 L2 정규화 투영 헤드를 추가하고 125,000장의 무라벨 프레임(Open Images 50,000장 + Wikimedia Commons CC0-1.0/PDM-1.0 영상 75,000장, 평가셋 제외, DISC21 미포함)으로 SSCD 교사 출력에 증류한 뒤 ONNX FP32로 내보냄.\n"
    "  백본 소스: https://huggingface.co/timm/mobilenetv4_conv_medium.e500_r256_in1k · https://github.com/huggingface/pytorch-image-models\n"
    "  증류 교사(배포물 미포함): SSCD (sscd_disc_mixup) — MIT. Copyright (c) Meta Platforms, Inc. and affiliates. (https://github.com/facebookresearch/sscd-copy-detection)\n"
    "ONNX Runtime (onnxruntime 공유 라이브러리) — MIT. Copyright (c) Microsoft Corporation.\n"
    "  dupesift는 실행 시 이 라이브러리를 동적으로 불러온다(ort crate, load-dynamic).\n"
    "  ONNX Runtime의 제3자 고지는 THIRD-PARTY-ONNXRUNTIME.txt로 함께 배포한다.\n"
    "  Windows 배포물은 ONNX Runtime DirectML 빌드(Microsoft.ML.OnnxRuntime.DirectML, MIT)를 쓴다.\n"
    "  함께 배포하는 DirectML.dll(Microsoft.AI.DirectML)은 MIT가 아니라 Microsoft DirectML 소프트웨어\n"
    "  사용 조건(LICENSE-DIRECTML.txt)을 따르며, 그 제3자 고지는 THIRD-PARTY-DIRECTML.txt다.\n"
    "  Linux는 OpenVINO 1.8.1 실행 공급자 플러그인과 런타임 라이브러리를 함께 사용한다.\n"
    "  OpenVINO 제3자 고지는 THIRD-PARTY-OPENVINO.txt로 함께 배포한다.\n"
    "  소스: https://github.com/microsoft/onnxruntime\n"
    "  전문: THIRD-PARTY-PRECISE-SCAN.txt\n"
)

w("-" * 76 + "\n구성요소 목록 — crates(Rust) %d · npm %d\n" % (n_crate, n_npm) + "-" * 76 + "\n")
for eco, name, ver, expr in flat:
    w(f"  [{eco}] {name} {ver} — {expr}\n")

w("\n" + "-" * 76 + "\n라이선스 전문\n" + "-" * 76 + "\n")
for text, g in sorted(groups.items(), key=lambda kv: (-len(kv[1]["pkgs"]), kv[1]["id"])):
    pkgs = sorted(g["pkgs"])
    w("\n" + "#" * 76 + "\n")
    w(f"# 다음 {len(pkgs)}개 구성요소에 적용 ({g['id']}):\n")
    for eco, name, ver in pkgs:
        w(f"#   [{eco}] {name} {ver}\n")
    w("#" * 76 + "\n")
    w(text + "\n")

content = "\n".join(line.rstrip() for line in buf.getvalue().splitlines()) + "\n"
open(OUT, "w", encoding="utf-8", newline="\n").write(content)
with open(FFMPEG_MANIFEST, "rb") as source:
    manifest = tomllib.load(source)["ffmpeg"]
with open(os.path.join(ROOT, "vendor", "ffmpeg", "COPYING.LGPLv2.1"), encoding="utf-8") as source:
    lgpl_text = source.read().replace("\r\n", "\n").rstrip("\n") + "\n"
for platform in ("windows", "linux"):
    config = manifest["platforms"][platform + "-x86_64"]
    build = config.get("build", manifest["build"])
    # BtbN build names end in -g<commit>-<date>; the release tag is the download path segment.
    commit = build.split("-g", 1)[1].split("-", 1)[0]
    build_tag = config["url"].split("/releases/download/", 1)[1].split("/", 1)[0]
    linking = (
        "Windows 배포물은 FFmpeg 공유 라이브러리(avcodec·avformat 등 DLL)를 ffmpeg.exe/ffprobe.exe 옆에\n"
        "동봉합니다. 같은 이름의 호환 LGPL 빌드 DLL로 교체할 수 있습니다.\n"
        if platform == "windows"
        else "Linux 배포물과 Docker 이미지는 정적 링크된 ffmpeg/ffprobe 실행 파일입니다. dupesift는 이를\n"
        "별도 프로세스로 호출하므로 다른 LGPL FFmpeg 빌드의 실행 파일로 교체할 수 있습니다.\n"
    )
    notice = (
        "FFmpeg / ffprobe — 제3자 고지\n"
        f"Manifest-Build: {build}\n"
        f"배포 아카이브: {config['url']}\n"
        "라이선스: LGPL-2.1-or-later (매니페스트의 LGPL 빌드, --enable-gpl 미사용)\n"
        "Copyright (c) the FFmpeg developers\n"
        f"대응 소스(FFmpeg 커밋 {commit}): https://github.com/FFmpeg/FFmpeg/tree/{commit}\n"
        f"  소스 아카이브: https://github.com/FFmpeg/FFmpeg/archive/{commit}.tar.gz\n"
        f"빌드 스크립트(이 빌드의 태그): https://github.com/BtbN/FFmpeg-Builds/tree/{build_tag}\n"
        "프로젝트: https://ffmpeg.org/\n"
        + linking
        + "\n"
        + "-" * 76
        + "\nGNU Lesser General Public License v2.1 전문\n"
        + "-" * 76
        + "\n"
        + lgpl_text
    )
    path = os.path.join(ROOT, "vendor", "ffmpeg", f"THIRD-PARTY-FFMPEG-{platform}.txt")
    with open(path, "w", encoding="utf-8", newline="\n") as output:
        output.write(notice)
with open(MODELS_MANIFEST, "rb") as source:
    student = tomllib.load(source)["models"]["student_medium256_ep30"]
with open(ORT_MANIFEST, "rb") as source:
    ort = tomllib.load(source)["onnxruntime"]
precise_notice = (
    "정밀 검사(precise scan) 구성요소 — 제3자 고지\n"
    f"Manifest-Model: {student['model_id']} sha256={student['sha256']}\n"
    f"Manifest-OnnxRuntime: windows={ort['windows_version']} linux={ort['linux_version']}\n"
    f"Manifest-OpenVINO-Plugin: {ort['openvino_version']}\n\n"
    f"Precise-scan distilled student model ({student['file']}) — {student['license']}\n"
    f"Base backbone: {student['backbone']} (ImageNet-1k pretrained, Apache-2.0 via timm / pytorch-image-models)\n"
    f"Backbone card: {student['backbone_source']}\n"
    f"timm source: {student['timm_source']}\n"
    "Modifications: dupesift replaced the classifier with a 512-d L2-normalized projection head,\n"
    "  distilled the weights against teacher embeddings (scripts/distill), and exported the derivative\n"
    "  weights to ONNX FP32. This ONNX derivative remains subject to Apache-2.0 (not MIT).\n\n"
    "Training data provenance:\n"
    f"  {student['training_data']}\n"
    "  - Open Images (50,000 frames) and Wikimedia Commons video frames (75,000 frames from 19 CC0-1.0\n"
    "    and 233 Public Domain Mark 1.0 sources), screened disjoint from evaluation datasets.\n"
    "  - DISC21 / ISC2021 (CC BY-NC 4.0) was used for validation only and excluded from training.\n"
    "  - Note: software/model licenses do not by themselves settle third-party privacy, publicity,\n"
    "    or source-media rights in every jurisdiction.\n\n"
    f"Distillation teacher (not distributed in releases): SSCD ({student['teacher_model']}) — {student['teacher_license']}\n"
    f"Source: {student['teacher_source']}\n"
    "Note: facebookresearch/sscd-copy-detection originally used CC BY-NC 4.0 and was relicensed to MIT\n"
    "  on 2022-07-18 (commit 6db4262c5d7896417d6d4d3737a0393ff7726201); no separate noncommercial\n"
    "  weight terms are attached to the published pretrained files, so the teacher license does not\n"
    "  impose a noncommercial restriction on the distilled student. Meta's copyright and MIT notice\n"
    "  are retained below for attribution.\n\n"
    f"{APACHE_2_0_TEXT}\n"
    "MIT License (SSCD distillation teacher attribution)\n\n"
    f"{student['teacher_copyright']}\n\n"
    f"{MIT_TEXT}\n"
    f"ONNX Runtime — Windows {ort['windows_version']} / Linux {ort['linux_version']}\n"
    "Source: https://github.com/microsoft/onnxruntime\n"
    "Third-party notices of ONNX Runtime: THIRD-PARTY-ONNXRUNTIME.txt\n\n"
    "MIT License\n\n"
    "Copyright (c) Microsoft Corporation\n\n"
    f"{MIT_TEXT}\n"
    f"DirectML (Windows, Microsoft.AI.DirectML {ort['platforms']['windows-x86_64']['directml']['version']})"
    " — Microsoft Software License Terms for DirectML\n"
    "License: LICENSE-DIRECTML.txt · Third-party notices: THIRD-PARTY-DIRECTML.txt\n\n"
    f"OpenVINO EP plugin {ort['openvino_version']} — MIT package; Apache-2.0 runtime\n"
    "Source: https://www.nuget.org/packages/Intel.ML.OnnxRuntime.EP.OpenVINO/1.8.1\n"
    "Third-party notices: THIRD-PARTY-OPENVINO.txt\n"
)
with open(PRECISE_NOTICE, "w", encoding="utf-8", newline="\n") as output:
    output.write(precise_notice)
print(
    f"wrote {OUT}: {len(buf.getvalue())} bytes, "
    f"{len(flat)} packages ({n_crate} crates + {n_npm} npm), "
    f"{len(groups)} unique license texts"
)
