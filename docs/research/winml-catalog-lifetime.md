# Windows ML catalog lifetime on Windows

## Crash evidence

The December 1 server dump matches Application Error 1000 for WinML 2.5.96.5615. The minidump exception stream records an **execute** access violation (exception parameter 0 equals 8). The instruction pointer and the inaccessible address are identical. The unloaded-module stream places that address at offset 0x569a0 in the former WinML image. The three staged runtime DLLs previously matched the pinned package hashes.

LLDB selected thread 27 (TID 0x5e6c). Resolving its two ntdll return addresses against Microsoft's public PDB matching the dump's CodeView GUID and age gives the following stack, from the fault outward:

    unloaded WinML image
    ntdll!TppTimerpExecuteCallback + 0xb3
    ntdll!TppWorkerThread + 0x8f6
    kernel32!BaseThreadInitThunk
    ntdll!RtlUserThreadStart

This was a Windows thread-pool timer callback. The dump does not identify who scheduled the timer or show the thread-creation stack. It establishes that unmapping preceded the callback fault, but contains no release timestamp or FreeLibrary call trace. At d88cd19d, catalog_libraries explicitly released the catalog and then dropped its only owned library reference.

The captured process command line does not contain the probe switch. Confidence is high for execution in an unloaded WinML image in this server, and moderate for that mechanism in the intermittent probe child, which uses the same discovery routine. No fresh device trials were run on either revision (0 before, 0 after). The original dump was already available; no WER registry settings were changed. This machine has a history of unexpected power loss and GPU freezes.

## API contracts

- The versioned package header declares synchronous catalog creation, enumeration, readiness and release; it exposes no catalog-wide worker drain or safe-to-unload notification. Microsoft's Foundry Local design describes the C ABI separately from the ORT environment. Neither is a promise that final catalog release makes the DLL immediately unloadable. [Pinned package](https://www.nuget.org/packages/Microsoft.Windows.AI.MachineLearning/2.5.96) · [Microsoft catalog API summary](https://github.com/microsoft/Foundry-Local/blob/main/sdk_v2/cpp/docs/EpDetectionPlan.md)
- Windows ML readiness can update the application's runtime dependency graph. ORT registers the EP factory library and requires all sessions using it to be destroyed before unregistering it. That ordering applies to the EP plugin; it supplies no synchronization for the catalog manager DLL. [Windows ML registration](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/register-execution-providers) · [ORT plugin registration](https://onnxruntime.ai/docs/execution-providers/plugin-ep-libraries/usage.html)
- Microsoft lists 2.5.96 with ORT 1.28.3. The release notes reviewed give no fix or unload guarantee for this failure. A historical DirectML AV report concerned a different DLL/version problem and cannot confirm this bug. [Windows ML versions](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/onnx-versions) · [Windows App SDK release notes](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/release-notes/windows-app-sdk-2-0) · [ORT issue 2378](https://github.com/microsoft/onnxruntime/issues/2378)

## Alternatives

Resource and startup effects below are qualitative. No timing or working-set deltas were measured.

| Option | Safety and provider coverage | Cost and compatibility |
| --- | --- | --- |
| Keep one owning DLL reference after successful load | Keeps the identified code mapped in both server and child. Releases the catalog after enumeration. Preserves vendor EP discovery and built-in DirectML fallback. | One loader reference and retained mapping per GPU-using process. Lazy startup. Daemon only. |
| Pin with GetModuleHandleExW | Also prevents unloading and survives an unrelated unbalanced FreeLibrary. No evidence of an unbalanced release here. | Same mapping for process lifetime, irreversible pin and extra Win32 call. Daemon only. [Win32 pin semantics](https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-getmodulehandleexw) |
| Release catalog, then wait | Already releases in that order. No documented drain found. Sleeping would leave a timing race; joining private threads could deadlock. | A real drain could allow reclamation, at the cost of waiting. Reconsider if Microsoft publishes a contract. |
| Discover in a child and pass provider paths | Isolates the catalog from the server. Would need evidence that the parent can load all package dependencies using paths discovered in another process. | Process launch, path validation, stale-path handling, and child protocol changes. Obtain approval for IPC changes before implementation. |
| Skip catalog and use bundled EPs | Built-in DirectML can operate without the catalog. Vendor-specific EPs may require device-specific packages. A bundled DirectML runtime DLL is not itself an ORT factory plugin. | Avoids catalog mapping and discovery time, changes accelerator coverage. Direct bundling of vendor EPs changes packaging and update responsibility. [Microsoft provider inventory](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/supported-execution-providers) |

**Recommendation:** retain a successful load for the process lifetime. Cache a completed provider inventory, including a legitimately empty inventory. Leave both the loader and inventory caches uninitialized on a DLL load error so a later GPU session request can try again. This preserves the existing probe stage diagnostics and cooldown retry without changing IPC or any stored format.
