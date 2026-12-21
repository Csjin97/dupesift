# ONNX Runtime GPU Options for Precise Scan (Research Report)

**Date**: 2026-11-19  
**Status**: Stage 0 Complete (Research Only, No Product Code)  
**Related Plan**: `2026-11-19-gpu-inference.md` (implemented and removed 2026-12-02; decisions in [precise-scan](../design/precise-scan.md) "GPU")  
**Rust Crate**: `ort` 2.0.0-rc.13 (`load-dynamic`, `api-22`; product features as shipped: `directml` on Windows, `cuda` on Unix, no `migraphx` since AMD is deferred; see `crates/dupesift-daemon/Cargo.toml`)  
**Baseline CPU Runtime**: ONNX Runtime 1.32.0 ([vendor/onnxruntime/MANIFEST.toml](../../vendor/onnxruntime/MANIFEST.toml))

---

## Executive Summary & Target Recommendations

| Target | Recommended Approach | Chosen Package / Artifact | Recommended ORT Version | Rationale |
| :--- | :--- | :--- | :--- | :--- |
| **Windows zip (Windows ML)** | **Self-contained Windows ML** | `Microsoft.Windows.AI.MachineLearning` 2.5.96 | **1.28.3** (carried by WinML) | **User decision (2026-11-19): Windows uses Windows ML instead of legacy DirectML.** Carries standard `onnxruntime.dll` (1.28.3) with built-in CPU and DirectML EPs (works offline on Windows 10 19H1+ and Windows 11 without installer/MSIX/admin rights), plus flat C API `WinMLEpCatalog*` to acquire certified vendor EPs (TensorRT, OpenVINO, QNN) on Windows 11 24H2+. |
| **Linux/Docker (NVIDIA CUDA)** | **Option A (Replace runtime)** | `Microsoft.ML.OnnxRuntime.Gpu.Linux` 1.32.0 | **1.32.0** | Matches the pinned 1.32.0 CPU baseline. Microsoft publishes no standalone CUDA plugin EP package on NuGet or PyPI. Full GPU build drops in `libonnxruntime.so` + `libonnxruntime_providers_cuda.so` with built-in CPU fallback. |
| **Linux/Docker (Intel OpenVINO)** | **Option B (Plugin EP)** | Core: `Microsoft.ML.OnnxRuntime` 1.32.0<br>Plugin: `Intel.ML.OnnxRuntime.EP.OpenVINO` 1.8.1 | **1.32.0** | Built-in OpenVINO EP is officially deprecated. Intel's standalone plugin EP package bundles all OpenVINO 2026.4 runtime libraries self-contained, works directly with ORT 1.32.0 core via `RegisterExecutionProviderLibrary` / `SessionOptionsAppendExecutionProvider_V2`, and preserves CPU core 1.32.0 intact. |
| **Linux/Docker (AMD MIGraphX)** | **Deferred (later)** | — | — | **User decision (2026-11-19): AMD is deferred (no work on it for now; no `-amd` Docker tag).** |

---

## Target 1: Windows Zip — Standalone DirectML (`Microsoft.ML.OnnxRuntime.DirectML`)

*Note: As of 2026-11-19, the user decided to adopt Windows ML (Target 1b below) for the Windows zip release. The standalone DirectML evaluation is retained here for technical comparison.*

DirectML enables GPU-accelerated inference across DirectX 12 capable hardware (NVIDIA, AMD, Intel iGPU/Arc, Qualcomm Adreno) without vendor-specific runtime installations.

### Comparison Table: Target 1 (Windows Zip - Standalone DirectML)

| Evaluation Item | Option A: Replace Bundled Runtime (`Microsoft.ML.OnnxRuntime.DirectML`) | Option B: Keep CPU Core + DirectML Plugin EP |
| :--- | :--- | :--- |
| **Package Name & Version** | `Microsoft.ML.OnnxRuntime.DirectML` **1.24.4**<br>Dependency: `Microsoft.AI.DirectML` **1.15.4** | **None** (No official DirectML plugin EP package published) |
| **Primary Source URLs** | NuGet API (checked 2026-11-19):<br>- [Microsoft.ML.OnnxRuntime.DirectML 1.24.4](https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.directml/1.24.4/microsoft.ml.onnxruntime.directml.1.24.4.nupkg)<br>- [Microsoft.AI.DirectML 1.15.4](https://api.nuget.org/v3-flatcontainer/microsoft.ai.directml/1.15.4/microsoft.ai.directml.1.15.4.nupkg) | N/A |
| **SHA-256 (Package / Files)** | - `microsoft.ml.onnxruntime.directml.1.24.4.nupkg`:<br>  `57E9F11B73437BEF7A309496135D4C1F96B1A8E9DDBA60013FA27BFC1D788681`<br>- `microsoft.ai.directml.1.15.4.nupkg`:<br>  `4E7CB7DDCE8CF837A7A75DC029209B520CA0101470FCDF275C1F49736A3615B9` | N/A |
| **Native Runtime Files & Unpacked Size** | Required runtime files for `win-x64`:<br>1. `onnxruntime.dll`: 17,328,152 bytes (~16.52 MB)<br>2. `onnxruntime_providers_shared.dll`: 22,040 bytes (~21.5 KB)<br>3. `DirectML.dll`: 18,527,776 bytes (~17.67 MB)<br>**Total runtime native size**: **35,877,968 bytes (~34.22 MB)** | N/A |
| **License & Redistribution Terms** | - `Microsoft.ML.OnnxRuntime.DirectML`: **MIT License**.<br>- `Microsoft.AI.DirectML`: **Microsoft Software License Terms for DirectX Machine Learning (DirectML)**.<br>Section 1(a) explicitly permits copying and distributing the software in applications/services developed for Windows and Xbox. Redistribution inside dupesift Windows zip is **fully permitted**. Must include `LICENSE` and `ThirdPartyNotices.txt`. | N/A |
| **Runtime Dependencies on Host** | - Windows 10 (version 1809+ / build 17763+) or Windows 11.<br>- GPU with DirectX 12 Feature Level 11_0 or higher.<br>- WDDM 2.4+ graphics driver.<br>- No external vendor SDK / toolkit required. | N/A |
| **Supported Hardware** | Broad hardware support: NVIDIA (Maxwell+), AMD (GCN 2nd gen+, RDNA 1/2/3/4), Intel (Core 6th gen+ iGPU, Arc discrete GPUs), Qualcomm Adreno. | N/A |
| **Maintenance Status** | `Microsoft.ML.OnnxRuntime.DirectML` is officially in **sustained engineering** (maintenance mode; newer releases paused at 1.24.4 while CPU packages advanced to 1.32.0). Microsoft shifted active development to Windows ML. | N/A |
| **`ort` 2.0.0-rc.13 Support** | **Full support**: `ort` feature `directml` with `load-dynamic`.<br>Invokes `OrtSessionOptionsAppendExecutionProvider_DML` / `DML2`. DirectML requires sequential execution without memory pattern (`with_parallel_execution(false)`, `with_memory_pattern(false)`). | N/A |
| **CPU Fallback Behavior** | **Yes**: `onnxruntime.dll` from the DirectML package contains the default CPU Execution Provider built in. When DirectML is unavailable or fails, inference automatically falls back to CPU. | N/A |

---

## Target 1b: Windows ML (`Microsoft.Windows.AI.MachineLearning`)

Following the user decision (2026-11-19), Windows ML is researched as the primary Windows runtime. Primary source investigation of NuGet packages, headers, binary exports, and Microsoft documentation clarifies the architecture and refutes earlier misconceptions:

> [!NOTE]
> **Correction on WinRT / C API**: The initial survey noted that Windows ML is a WinRT/COM surface. While higher-level Windows ML APIs (`LearningModel`, `LearningModelSession`) use WinRT projections, the official native package `Microsoft.Windows.AI.MachineLearning` (2.x) **actually bundles a standard `onnxruntime.dll` that exports `OrtGetApiBase` and the standard C `OrtApi`**. Furthermore, the execution provider catalog (`WinMLEpCatalog*`) is exposed as a **flat C API** (`include/WinMLEpCatalog.h`) exported by `Microsoft.Windows.AI.MachineLearning.dll`.

### Primary Source Verification & Deep Dive

#### 1. Exact Packages, Versions, and Unpackaged Desktop Deployment
- **Canonical Package**: `Microsoft.Windows.AI.MachineLearning` on NuGet.
  - Latest Stable: **2.5.96** (carries **ONNX Runtime 1.28.3**).
    - URL: `https://api.nuget.org/v3-flatcontainer/microsoft.windows.ai.machinelearning/2.5.96/microsoft.windows.ai.machinelearning.2.5.96.nupkg`
    - SHA-256: `CFACF1F9AE51DA6A3DFB4B033A3DF9A4585B581B85D6F7275E5E94C69752D5E0`
    - Download size: 104,228,879 bytes (~99.40 MB)
  - Experimental Release: **2.9.36-experimental** (carries **ONNX Runtime 1.30.1**).
    - URL: `https://api.nuget.org/v3-flatcontainer/microsoft.windows.ai.machinelearning/2.9.36-experimental/microsoft.windows.ai.machinelearning.2.9.36-experimental.nupkg`
- **Relationship with `Microsoft.WindowsAppSDK.ML`**:
  - `Microsoft.WindowsAppSDK.ML` (latest 2.7.0) is merely a thin wrapper package that depends transitively on `Microsoft.Windows.AI.MachineLearning` `[2.5.96, 3.0.0)` along with `Microsoft.WindowsAppSDK.Base`. It contains no separate ML engine binaries.
- **Unpackaged Desktop App Deployment (Our Rust Server in a Zip)**:
  - **No MSIX packaging required**.
  - **No admin rights required**.
  - **No bootstrapper or framework package installation required**.
  - For an unpackaged Win32/Rust executable, Microsoft officially supports **self-contained / binplaced deployment**: simply ship the native DLLs from `runtimes/win-x64/native/` alongside `dupesift-server.exe`:
    ```
    dupesift-windows-x86_64/
    ├── dupesift-server.exe
    ├── onnxruntime.dll                           (23,579,512 bytes, ~22.49 MB)
    ├── DirectML.dll                              (18,700,648 bytes, ~17.83 MB)
    └── Microsoft.Windows.AI.MachineLearning.dll   (979,792 bytes, ~956 KB)
    ```
  - Total unpacked native size: **43,260,000 bytes (~41.26 MB)**.
  - WinRT activation (if WinRT interfaces are ever called) uses OS-native registration-free WinRT available on Windows 10 19H1+.

#### 2. Minimum Windows Version & Fallback Thresholds
- **Base Runtime (Bundled DirectML + CPU)**:
  - **Minimum OS**: **Windows 10 19H1 (build 18362) or later**, including all Windows 11 versions.
  - On Windows 10 (19H1+) and Windows 11 (pre-24H2), the bundled `onnxruntime.dll` and `DirectML.dll` execute fully self-contained. Inference runs on DirectML (any DX12 GPU) or CPU without network dependencies.
- **Dynamic Catalog EP Downloads (`ExecutionProviderCatalog`)**:
  - **Minimum OS**: **Windows 11, version 24H2 (build 26100) or greater**.
  - Microsoft Learn explicitly specifies that dynamic background downloading and system-wide sharing of certified vendor EPs (TensorRT, OpenVINO, QNN, etc.) via the catalog requires Windows 11 24H2+.
  - **Behavior below Windows 11 24H2**: If `WinMLEpCatalogCreate` or `EnsureAndRegisterCertifiedAsync` is invoked on Windows 10 or Windows 11 23H2/22H2, catalog discovery/download is unavailable; the application transparently falls back to the pre-bundled DirectML execution provider or CPU.

#### 3. How a C/Rust Caller Interacts with Windows ML
- **Direct C `OrtApi` Access**:
  The `onnxruntime.dll` included in `Microsoft.Windows.AI.MachineLearning` exports the canonical symbol:
  ```c
  ORT_API_STATUS(const OrtApiBase*, OrtGetApiBase)(void);
  ```
  Therefore, Rust's `ort` crate can load it directly via:
  ```rust
  ort::init_from("path/to/onnxruntime.dll")
  ```
  This immediately provides full access to the standard `OrtApi` struct without any WinRT wrapper.
- **Flat C API for Execution Provider Catalog (`WinMLEpCatalog*`)**:
  `Microsoft.Windows.AI.MachineLearning.dll` exports a pure C ABI (`include/WinMLEpCatalog.h`):
  ```c
  STDAPI WinMLEpCatalogCreate(_Out_ WinMLEpCatalogHandle* catalog);
  STDAPI_(void) WinMLEpCatalogRelease(_In_opt_ WinMLEpCatalogHandle catalog);
  STDAPI WinMLEpCatalogEnumProviders(WinMLEpCatalogHandle catalog, WinMLEpEnumCallback callback, void* context);
  STDAPI WinMLEpCatalogFindProvider(WinMLEpCatalogHandle catalog, const char* providerName, const char* packageFamilyName, WinMLEpHandle* ep);
  STDAPI WinMLEpEnsureReady(WinMLEpHandle ep);
  STDAPI WinMLEpGetLibraryPath(WinMLEpHandle ep, size_t bufferSize, char* buffer, size_t* bufferUsed);
  STDAPI WinMLEpGetReadyState(WinMLEpHandle ep, WinMLEpReadyState* state);
  ```
- **How `ort` 2.0.0-rc.13 Drives It**:
  1. Once `WinMLEpGetLibraryPath` returns the path to a certified provider library (e.g. `onnxruntime_providers_tensorrt.dll` or `onnxruntime_providers_openvino.dll`), the caller invokes:
     ```rust
     env.register_ep_library(name, library_path)?; // Calls OrtApi::RegisterExecutionProviderLibrary
     ```
  2. The caller enumerates devices via `env.devices()` (`OrtApi::GetEpDevices`) and binds them to the session with `SessionBuilder::with_devices()` (`OrtApi::SessionOptionsAppendExecutionProvider_V2`).
- **What Rust Code / FFI is Missing**:
  - For DirectML + CPU fallback alone: **Zero missing code**. `ort`'s built-in `ort::ep::DirectML` and `load-dynamic` work directly against Windows ML's `onnxruntime.dll`.
  - For dynamic catalog discovery: A small Rust FFI module (~60 lines) in `dupesift-daemon` defining the C signatures of `WinMLEpCatalogCreate`, `WinMLEpCatalogFindProvider`, `WinMLEpEnsureReady`, `WinMLEpGetLibraryPath`, and `WinMLEpCatalogRelease` loaded via `libloading` from `Microsoft.Windows.AI.MachineLearning.dll`.

#### 4. Supported Execution Providers & Offline / Network Requirements
- **Pre-bundled / Offline Execution Providers**:
  - `DmlExecutionProvider` (DirectML): Pre-bundled via `DirectML.dll`. Works on all DirectX 12 hardware (NVIDIA, AMD, Intel, Qualcomm) **100% offline with zero network access**.
  - `CPUExecutionProvider`: Built into `onnxruntime.dll`. Works 100% offline.
- **Dynamically Downloaded Certified Execution Providers (Windows 11 24H2+ Online)**:
  - `NvTensorRtRtxExecutionProvider` (NVIDIA RTX GPUs)
  - `OpenVINOExecutionProvider` (Intel Arc discrete GPUs, Core Ultra iGPUs, NPUs)
  - `QNNExecutionProvider` (Qualcomm Snapdragon X Elite / Plus NPUs)
  - `VitisAIExecutionProvider` (AMD Ryzen AI NPUs)
  - `AMDGPUExecutionProvider` (AMD Radeon GPUs)
- **Offline User Handling**:
  - If a user is offline on Windows 11 24H2, `WinMLEpEnsureReady` will fail to fetch missing packages.
  - Calling `WinMLEpCatalogEnumProviders` inspects only locally present providers. If absent, dupesift logs an informative notice and immediately selects DirectML. Inference is never blocked for offline users.

#### 5. License and Redistribution Terms
- **License**: **Microsoft Software License Terms - Microsoft Windows ML Runtime** (`license.txt` in NuGet package).
- **Redistribution Rights (Section 3.a.i)**:
  > *"Any files that are binplaced with your application by the WindowsAppSDK NuGet package are, by definition, permitted to be redistributed. This applies to both framework package dependent and self-contained applications."*
- Dupesift is **explicitly permitted** to bundle `onnxruntime.dll`, `DirectML.dll`, and `Microsoft.Windows.AI.MachineLearning.dll` inside the Windows release zip. Must retain `license.txt` and `ThirdPartyNotices.txt`.

#### 6. Process Coexistence & CPU Fallback
- **Built-in CPU Fallback**:
  `onnxruntime.dll` in `Microsoft.Windows.AI.MachineLearning` exports `OrtSessionOptionsAppendExecutionProvider_CPU` and includes the complete CPU EP.
- **Process Coexistence Restriction (DLL Name Collision)**:
  - Both our CPU package (`Microsoft.ML.OnnxRuntime`) and Windows ML ship a library named `onnxruntime.dll`.
  - On Windows, the OS dynamic loader deduplicates loaded modules by base name in the process module list (`PEB.Ldr`). A second call to `LoadLibraryW` with the same file name resolves to the already-loaded module handle.
  - Attempting to load both `onnxruntime.dll` versions concurrently inside the same process results in symbol collisions and undefined behavior.
  - **Rule**: Windows ML's `onnxruntime.dll` must serve as the **sole** ONNX Runtime binary loaded in `dupesift-server.exe` on Windows. It fulfills both GPU (DirectML / catalog) and CPU duties seamlessly.

#### 7. Windows ML Recommendation
- **Recommendation**: Bundle `Microsoft.Windows.AI.MachineLearning` 2.5.96 binaries (`onnxruntime.dll` 1.28.3, `DirectML.dll` 1.15.4, `Microsoft.Windows.AI.MachineLearning.dll`) in the Windows release zip.
- **Architecture Strategy**:
  1. `dupesift-server` initializes `onnxruntime.dll` from the binplaced directory via `ort::init_from`.
  2. On Windows 11 24H2+, attempt to discover and register vendor-certified EPs via `WinMLEpCatalog` (e.g. `NvTensorRtRtxExecutionProvider` on NVIDIA RTX, `OpenVINOExecutionProvider` on Intel).
  3. If on Windows 10, Windows 11 pre-24H2, offline, or catalog EP is absent, use the built-in `DirectML` execution provider.
  4. If DirectML fails or GPU is disabled, use the built-in `CPU` execution provider in the same `onnxruntime.dll`.

---

## Target 2: Docker/Linux — NVIDIA (CUDA)

Hardware-accelerated inference on NVIDIA GPUs in Linux container environments.

### Comparison Table: Target 2 (Linux NVIDIA)

| Evaluation Item | Option A: Replace Bundled Runtime (`Microsoft.ML.OnnxRuntime.Gpu.Linux`) | Option B: Keep CPU Core + CUDA Plugin EP |
| :--- | :--- | :--- |
| **Package Name & Version** | `Microsoft.ML.OnnxRuntime.Gpu.Linux` **1.32.0** | **None** (No standalone `onnxruntime-ep-cuda` or `Microsoft.ML.OnnxRuntime.EP.Cuda` package published) |
| **Primary Source URLs** | NuGet API (checked 2026-11-19):<br>[Microsoft.ML.OnnxRuntime.Gpu.Linux 1.32.0](https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.gpu.linux/1.32.0/microsoft.ml.onnxruntime.gpu.linux.1.32.0.nupkg) | N/A (PyPI and NuGet queries for standalone CUDA EP packages return 404 / no official releases) |
| **SHA-256 (Package / Files)** | `microsoft.ml.onnxruntime.gpu.linux.1.32.0.nupkg`:<br>`3D01949BC846D41961B37988D1E63D782A6EFFCB93B650A6E0577FEF982D38B5`<br>Download size: 245,984,223 bytes (~234.59 MB) | N/A |
| **Native Runtime Files & Unpacked Size** | Required runtime native files for `linux-x64`:<br>1. `libonnxruntime.so`: 38,068,736 bytes (~36.31 MB)<br>2. `libonnxruntime_providers_cuda.so`: 289,454,752 bytes (~276.04 MB)<br>3. `libonnxruntime_providers_shared.so`: 14,632 bytes (~14.3 KB)<br>*(Optional: `libonnxruntime_providers_tensorrt.so`: 1,081,016 bytes; omitted if TensorRT is not used)*<br>**Total runtime native size**: **327,538,120 bytes (~312.36 MB)** | N/A |
| **License & Redistribution Terms** | **MIT License** (`LICENSE` included). Redistribution inside Docker images is **permitted**. Must retain `LICENSE` and `ThirdPartyNotices.txt` (341,120 bytes). | N/A |
| **Runtime Dependencies on Host / Image** | - NVIDIA driver on host: >= 535 (for CUDA 12.x) / >= 570 (for CUDA 13.x).<br>- CUDA runtime: CUDA 12.8 / 13.0 libraries.<br>- cuDNN: cuDNN 9.x major version.<br>- Container host: `nvidia-container-toolkit` (or `nvidia-docker2`).<br>- Container run flag: `--gpus all` (or device specification). | N/A |
| **Supported Hardware** | NVIDIA GPUs with Compute Capability >= 5.0 (Maxwell, Pascal, Volta, Turing, Ampere, Ada Lovelace, Hopper, Blackwell; e.g., GTX 900 series through RTX 50 series, Tesla/Quadro/A100/H100/B200). | N/A |
| **Maintenance Status** | **Active**. Actively maintained by Microsoft; updated with every major ONNX Runtime release. | N/A |
| **`ort` 2.0.0-rc.13 Support** | **Full support**: `ort` feature `cuda` with `load-dynamic`.<br>Invokes `OrtSessionOptionsAppendExecutionProvider_CUDA_V2`. | In theory, ORT C API supports `RegisterExecutionProviderLibrary` for `libonnxruntime_providers_cuda.so`, but Microsoft does not ship it as an isolated package. |
| **CPU Fallback Behavior** | **Yes**: `libonnxruntime.so` contains the full built-in CPU EP. If CUDA driver/device is missing or session initialization fails, inference automatically falls back to CPU. | N/A |

### Recommendation for Linux/Docker (NVIDIA)
- **Pick Option A**: Replace the bundled runtime in the `-nvidia` Docker image with `Microsoft.ML.OnnxRuntime.Gpu.Linux` 1.32.0 (`libonnxruntime.so`, `libonnxruntime_providers_cuda.so`, `libonnxruntime_providers_shared.so`).
- **Reasons**: Version 1.32.0 perfectly matches the pinned CPU baseline (no version skew). Option B is not packaged by Microsoft as a separate artifact.
- **Risks**: Image size increase (~312 MB uncompressed native libs, plus CUDA/cuDNN container dependencies).
- **Open Unknowns**: None.

---

## Target 3: Docker/Linux — Intel (OpenVINO, Incl. Integrated iGPU)

Hardware-accelerated inference across Intel CPUs, integrated GPUs (UHD/Iris Xe), discrete Arc GPUs, and NPUs.

### Comparison Table: Target 3 (Linux Intel)

| Evaluation Item | Option A: Replace Bundled Runtime (`Intel.ML.OnnxRuntime.OpenVino`) | Option B: Keep CPU Core + OpenVINO Plugin EP (`Intel.ML.OnnxRuntime.EP.OpenVINO`) |
| :--- | :--- | :--- |
| **Package Name & Version** | `Intel.ML.OnnxRuntime.OpenVino` **1.24.1** (NuGet) / `onnxruntime-openvino` **1.24.1** (PyPI) | `Intel.ML.OnnxRuntime.EP.OpenVINO` **1.8.1** (NuGet) / `onnxruntime-ep-openvino` **1.8.1** (PyPI) |
| **Primary Source URLs** | - [Intel.ML.OnnxRuntime.OpenVino 1.24.1 (NuGet)](https://api.nuget.org/v3-flatcontainer/intel.ml.onnxruntime.openvino/1.24.1/intel.ml.onnxruntime.openvino.1.24.1.nupkg)<br>- [onnxruntime-openvino 1.24.1 (PyPI)](https://pypi.org/project/onnxruntime-openvino/1.24.1/) | - [Intel.ML.OnnxRuntime.EP.OpenVINO 1.8.1 (NuGet)](https://api.nuget.org/v3-flatcontainer/intel.ml.onnxruntime.ep.openvino/1.8.1/intel.ml.onnxruntime.ep.openvino.1.8.1.nupkg)<br>- [onnxruntime-ep-openvino 1.8.1 (PyPI)](https://pypi.org/project/onnxruntime-ep-openvino/1.8.1/) |
| **SHA-256 (Package / Files)** | - `intel.ml.onnxruntime.openvino.1.24.1.nupkg`:<br>  `F53AD5F90E3D616970A5C65E4880EBBE92C9774E9727020661DB591CEA74A110`<br>  *(**BLOCKER**: NuGet package contains **win-x64 only**, no `linux-x64` binaries!)*<br>- PyPI wheel `onnxruntime_openvino-1.24.1-cp312-cp312-manylinux_2_28_x86_64.whl`:<br>  `d617fac2f59a6ab5ea59a788c3e1592240a129642519aaeaa774761dfe35150e` | `intel.ml.onnxruntime.ep.openvino.1.8.1.nupkg`:<br>`3393C78D385E51490A7264FD272731A2FA7FF45B84C33E37E6104FDEB2A12224`<br>Download size: 126,895,513 bytes (~121.02 MB) |
| **Native Runtime Files & Unpacked Size** | PyPI wheel unpacks ~210 MB native files. Built-in EP binary replaced. | Self-contained under `runtimes/linux-x64/native/`:<br>1. `libonnxruntime_providers_openvino_plugin.so`: 3,069,280 bytes<br>2. `libopenvino.so.2641`: 20,526,937 bytes<br>3. `libopenvino_intel_gpu_plugin.so`: 41,732,569 bytes<br>4. `libopenvino_intel_cpu_plugin.so`: 63,691,929 bytes<br>5. `libopenvino_intel_npu_plugin.so`: 10,595,337 bytes<br>6. Frontends & auto-plugins (`auto`, `hetero`, `onnx`, `ir`): ~9.5 MB<br>7. `libtbb.so.12` & allocators: ~590 KB<br>8. `libhwloc.so.15`: 473,321 bytes<br>9. `cache.json`: 8,840,377 bytes<br>**Total unpacked linux-x64 size**: **164,649,591 bytes (~157.02 MB)** |
| **License & Redistribution Terms** | MIT / Apache 2.0. Redistribution in Docker permitted with notices. | **MIT License** (`license type="expression" MIT`). Bundled OpenVINO libraries are Apache 2.0. Redistribution inside Docker images is **fully permitted**. Notice file `third-party-programs.txt` (13,680 bytes) must be retained. |
| **Runtime Dependencies on Host / Image** | Linux glibc 2.28+ (Ubuntu 20.04+). Intel GPU compute runtime (`intel-opencl-icd`, `intel-level-zero-gpu`). Container flag: `--device /dev/dri`. | Linux glibc 2.28+ (Ubuntu 20.04+). Intel GPU compute runtime (`intel-opencl-icd`, `intel-level-zero-gpu`). Container flag: `--device /dev/dri` (shares VAAPI hardware acceleration device nodes `card0`, `renderD128`).<br>**No external OpenVINO installation required** (runtime is bundled). |
| **Supported Hardware** | Intel integrated GPUs (HD/UHD/Iris Xe, Core 6th gen through Core Ultra), Intel Arc discrete GPUs (Alchemist, Battlemage), Intel Data Center GPU Flex / Max, Intel NPUs. | Same broad hardware support: Intel Core 6th gen+ iGPUs, Intel Arc A-Series and B-Series discrete GPUs, Intel Data Center GPUs, Intel NPUs, and Intel CPUs. |
| **Maintenance Status** | **DEPRECATED**. Intel and Microsoft officially deprecated the in-tree built-in OpenVINO EP in ONNX Runtime in favor of the standalone plugin EP. | **ACTIVE & RECOMMENDED**. Official Intel architecture for all modern ONNX Runtime releases. Compatible with ORT core 1.23.0 through 1.32.0+. |
| **`ort` 2.0.0-rc.13 Support** | Requires custom in-tree build of ORT; uses `SessionOptionsAppendExecutionProvider_OpenVINO_V2`. | **Full native support** via `ort` 2.0.0-rc.13 feature `api-22`:<br>1. `Environment::register_ep_library(name, path)` -> C API `RegisterExecutionProviderLibrary`.<br>2. `Environment::devices()` -> C API `GetEpDevices`.<br>3. `SessionBuilder::with_devices(devices, options)` -> C API `SessionOptionsAppendExecutionProvider_V2`. |
| **CPU Fallback Behavior** | Yes, `libonnxruntime.so` includes built-in CPU EP. | **Yes**: Base runtime remains the pinned `Microsoft.ML.OnnxRuntime` 1.32.0 CPU core. If the plugin fails to load or no Intel GPU is detected, the session falls back to CPU cleanly. |

### Recommendation for Linux/Docker (Intel)
- **Pick Option B**: Keep the pinned `Microsoft.ML.OnnxRuntime` 1.32.0 CPU core and deploy `Intel.ML.OnnxRuntime.EP.OpenVINO` 1.8.1 as a plugin execution provider in the single Linux archive and `latest` Docker image.
- **Reasons**:
  1. Built-in OpenVINO EP is officially deprecated; Option B is Intel's active, supported distribution path.
  2. The NuGet package for Option A has no Linux binaries; Option B provides verified Linux-x64 binaries with all required OpenVINO 2026.4 runtime libraries bundled.
  3. Preserves the exact 1.32.0 CPU core without version mismatch or rebuilding.
  4. Fully supported in `ort` 2.0.0-rc.13 via `api-22` (`register_ep_library` + `with_devices`).
- **Risks**: Dynamic registration must be executed on `ort::Environment` before session creation; if registration path is missing, graceful fallback to CPU must be verified.
- **Open Unknowns**: None regarding binary availability or API.

### OpenVINO telemetry in the distributed runtime

- The [OpenVINO 2026 telemetry documentation](https://docs.openvino.ai/2026/about-openvino/additional-resources/telemetry.html)
  describes anonymous telemetry from OpenVINO Python tools and the `opt_in_out --opt_out` control.
- In the [official maintainer answer on `openvinotoolkit/openvino#28796`](https://github.com/openvinotoolkit/openvino/discussions/28796),
  Intel states that telemetry is sent only from Python OpenVINO tools; embedding the OpenVINO C++
  library sends none. The product therefore does not gain a network telemetry path merely by
  registering this C++ plugin.
- The official `openvino-telemetry` 2025.2.0 Python package writes a single `0` for opt-out (and `1`
  for opt-in) to `~/intel/openvino_telemetry` on Linux. Its source and release are available from the
  [official telemetry repository](https://github.com/openvinotoolkit/telemetry) and
  [PyPI package](https://pypi.org/project/openvino-telemetry/2025.2.0/).
- Defense in depth: the Docker image pre-creates its container-local `/root/intel/openvino_telemetry`
  with `0`. The Linux daemon and `dupesift-linux-x86_64.tar.gz` do not write `$HOME` or any other
  host-side OpenVINO consent file, because the C++ runtime itself sends no telemetry and user consent
  for unrelated OpenVINO tools is outside dupesift's scope.

---

## Target 4: Docker/Linux — AMD (MIGraphX / ROCm) [DEFERRED]

> [!IMPORTANT]
> **User Decision (2026-11-19)**: AMD support is **deferred**. No work will be done on it for now, and no `-amd` Docker tag will be published in the current phase. The research findings below are preserved for future reference.

### Evaluation Summary: Target 4 (Linux AMD)

| Evaluation Item | Option A: Replace Bundled Runtime (`InferenceEngine.ROCm.Runtime.linux-x64` / AMD Manylinux) | Option B: Keep CPU Core + AMD Plugin EP (`onnxruntime-ep-amdgpu`) |
| :--- | :--- | :--- |
| **Package Name & Version** | **Package 1 (NuGet)**: `InferenceEngine.ROCm.Runtime.linux-x64` **1.24.1.66**<br>**Package 2 (AMD Repo)**: `onnxruntime_migraphx` **1.23.2** (ROCm 7.2.4) | `onnxruntime-ep-amdgpu` **0.0.0** / `onnxruntime-ep-migraphx` **0.0.0** (PyPI placeholders) |
| **Primary Source URLs** | - NuGet: [InferenceEngine.ROCm.Runtime.linux-x64 1.24.1.66](https://api.nuget.org/v3-flatcontainer/inferenceengine.rocm.runtime.linux-x64/1.24.1.66/inferenceengine.rocm.runtime.linux-x64.1.24.1.66.nupkg)<br>- AMD Repo: [repo.radeon.com/rocm/manylinux/rocm-rel-7.2.4/](https://repo.radeon.com/rocm/manylinux/rocm-rel-7.2.4/) | - PyPI: [onnxruntime-ep-amdgpu](https://pypi.org/project/onnxruntime-ep-amdgpu/) (version 0.0.0 "comming soon")<br>- PyPI: [onnxruntime-ep-migraphx](https://pypi.org/project/onnxruntime-ep-migraphx/) (version 0.0.0 "comming soon") |
| **SHA-256 (Package / Files)** | `InferenceEngine.ROCm.Runtime.linux-x64.1.24.1.66.nupkg`:<br>`BE80E6CE3E32A2C6463CE3DE2E0EA0F3C1111A16FD1DBBADE25EB341FB02F109`<br>Download size: 9,726,116 bytes (~9.28 MB) | N/A (Uploaded 0.0.0 wheels are 1 KB empty placeholders) |
| **Native Runtime Files & Unpacked Size** | Required runtime files for `linux-x64`:<br>1. `libonnxruntime.so`: 28,835,416 bytes (~27.50 MB)<br>2. `libonnxruntime_providers_migraphx.so`: 550,304 bytes (~537.4 KB)<br>3. `libonnxruntime_providers_shared.so`: 15,288 bytes (~14.9 KB)<br>**Total runtime native size**: **29,401,008 bytes (~28.04 MB)** | N/A |
| **License & Redistribution Terms** | **MIT License** (`LICENSE` included). Redistribution inside Docker images is **permitted**. Must retain `LICENSE` and notices. | N/A |
| **Runtime Dependencies on Host / Image** | - Host AMD kernel driver: `amdgpu` driver with ROCm support.<br>- ROCm runtime in image: ROCm 7.x user-space libraries and `migraphx` package.<br>- Container device flags: `--device /dev/kfd --device /dev/dri --group-add video --group-add render`. | N/A |
| **Supported Hardware** | - AMD Instinct accelerators (MI100, MI200, MI300) and high-end RDNA3 GPUs (RX 7900 XTX/XT).<br>- Consumer RDNA2/RDNA3 (RX 6000/7000) require `HSA_OVERRIDE_GFX_VERSION`.<br>- Integrated Radeon iGPUs: Very limited / unconfirmed ROCm support. | N/A |
| **Maintenance Status** | Legacy `ROCmExecutionProvider` in ORT is deprecated. `MIGraphXExecutionProvider` is AMD's official path. | Placeholder status. Unreleased. |
| **`ort` 2.0.0-rc.13 Support** | Full support via feature `migraphx` (`OrtSessionOptionsAppendExecutionProvider_MIGraphX`). | N/A |
| **CPU Fallback Behavior** | Yes: `libonnxruntime.so` contains the built-in CPU EP. | N/A |

---

## Technical Feasibility & `ort` 2.0.0-rc.13 Integration Analysis

Inspection of the `ort` 2.0.0-rc.13 crate source code (`~/.cargo/registry/src/index.crates.io-*/ort-2.0.0-rc.13`) confirms the exact API calls for all options:

### 1. In-Tree / Replacement Providers (Option A & Windows ML Base)
Enabled via `load-dynamic` and provider feature flags in `crates/dupesift-daemon/Cargo.toml`:
- **DirectML / Windows ML DirectML** (`features = ["directml"]`):
  `ort::ep::DirectML::default().build()` calls `OrtApi::SessionOptionsAppendExecutionProvider_DML` / `DML2`.
- **CUDA** (`features = ["cuda"]`):
  `ort::ep::CUDA::default().build()` calls `OrtApi::SessionOptionsAppendExecutionProvider_CUDA_V2`.
- **MIGraphX** (`features = ["migraphx"]`):
  `ort::ep::MIGraphX::default().build()` calls `OrtApi::SessionOptionsAppendExecutionProvider_MIGraphX`.

### 2. Plugin Execution Providers (Option B, Used for Intel OpenVINO & Windows ML Catalog EPs)
Enabled via `features = ["api-22", "load-dynamic"]` in `dupesift-daemon`:
- **Plugin Registration**:
  `ort::environment::Environment::register_ep_library(name, path)` calls `OrtApi::RegisterExecutionProviderLibrary(env, registration_name, path)`.
- **Device Discovery**:
  `env.devices()` calls `OrtApi::GetEpDevices(env, &mut ptrs, &mut len)`.
- **Session Configuration**:
  `Session::builder().with_devices(devices, options)` calls `OrtApi::SessionOptionsAppendExecutionProvider_V2(session_options, env, device_ptrs, len, option_keys, option_vals, num_options)`.
- **Cleanup**:
  `ExecutionProviderLibrary::unregister(self)` calls `OrtApi::UnregisterExecutionProviderLibrary(env, registration_name)`.

### 3. Windows ML Execution Provider Catalog Integration (Optional Extension)
`Microsoft.Windows.AI.MachineLearning.dll` exports the flat C API:
- `WinMLEpCatalogCreate(&catalog)`
- `WinMLEpCatalogFindProvider(catalog, "OpenVINOExecutionProvider", NULL, &ep)` / `WinMLEpCatalogEnumProviders(...)`
- `WinMLEpEnsureReady(ep)`
- `WinMLEpGetLibraryPath(ep, buf_size, buf, &used)`
- The resolved `libraryPath` is then fed directly into `Environment::register_ep_library(name, library_path)`.

---

## Open Unknowns & Risks Summary

1. **Windows ML Version Alignment (1.28.3 vs 1.32.0)**:
   - `Microsoft.Windows.AI.MachineLearning` 2.5.96 carries ONNX Runtime 1.28.3 (while the experimental 2.9.36 carries 1.30.1).
   - If Windows ships 1.28.3 while Linux ships 1.32.0, the SSCD embedding outputs must be tested on both versions to ensure numerical consistency across platforms.
2. **Intel OpenVINO Device Permissions in Unraid / Docker**:
   - Access to `/dev/dri/renderD128` is required. If permissions are restricted on NAS systems (e.g. Unraid), the plugin will fail to initialize and fall back to CPU. The daemon's fallback logic must handle this without panicking.
3. **AMD Support Deferred**:
   - AMD ROCm/MIGraphX research is completed but active adoption is deferred per the user decision.
