# full 모드가 Normal로 복원해도 평가 서버와 그 자식의 BelowNormal 제한을 유지한다.
function Initialize-EvalPrioritySupport {
    if (-not ('dupesiftEvalPriority' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

public static class dupesiftEvalPriority {
    private const uint JOB_OBJECT_LIMIT_PRIORITY_CLASS = 0x20;
    private const uint JOB_OBJECT_LIMIT_JOB_MEMORY = 0x200;
    private const uint JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000;
    [StructLayout(LayoutKind.Sequential)]
    private struct BasicLimit {
        public long ProcessTime;
        public long JobTime;
        public uint Flags;
        public UIntPtr MinimumWorkingSet;
        public UIntPtr MaximumWorkingSet;
        public uint ActiveProcesses;
        public UIntPtr Affinity;
        public uint Priority;
        public uint Scheduling;
    }
    [StructLayout(LayoutKind.Sequential)]
    public struct IoCounters {
        public ulong Reads, Writes, Others, ReadBytes, WriteBytes, OtherBytes;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct BasicAccounting {
        public long TotalUserTime, TotalKernelTime, ThisPeriodTotalUserTime, ThisPeriodTotalKernelTime;
        public uint TotalPageFaultCount, TotalProcesses, ActiveProcesses, TotalTerminatedProcesses;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct BasicAndIoAccounting {
        public BasicAccounting Basic;
        public IoCounters Io;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct ExtendedLimit {
        public BasicLimit Basic;
        public IoCounters Io;
        public UIntPtr ProcessLimit, JobLimit, PeakProcessMemory, PeakJobMemory;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern SafeFileHandle CreateJobObject(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetInformationJobObject(SafeFileHandle job, int kind, ref ExtendedLimit limits, uint size);
    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool AssignProcessToJobObject(SafeFileHandle job, IntPtr process);
    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool QueryInformationJobObject(SafeFileHandle job, int kind, out ExtendedLimit limits, uint size, IntPtr returnedSize);
    [DllImport("kernel32.dll", SetLastError = true, EntryPoint = "QueryInformationJobObject")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool QueryBasicAndIo(SafeFileHandle job, int kind, out BasicAndIoAccounting acct, uint size, IntPtr returnedSize);

    public static ulong PeakCommitted(SafeFileHandle job) {
        ExtendedLimit limits;
        if (!QueryInformationJobObject(job, 9, out limits, (uint)Marshal.SizeOf(typeof(ExtendedLimit)), IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return limits.PeakJobMemory.ToUInt64();
    }

    public static IoCounters JobIoCounters(SafeFileHandle job) {
        BasicAndIoAccounting acct;
        if (!QueryBasicAndIo(job, 8, out acct, (uint)Marshal.SizeOf(typeof(BasicAndIoAccounting)), IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return acct.Io;
    }

    private static readonly System.Collections.Generic.Dictionary<IntPtr, SafeFileHandle> ports = new System.Collections.Generic.Dictionary<IntPtr, SafeFileHandle>();
    [StructLayout(LayoutKind.Sequential)]
    private struct CompletionPort { public IntPtr Key, Port; }
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern SafeFileHandle CreateIoCompletionPort(IntPtr file, IntPtr port, UIntPtr key, uint threads);
    [DllImport("kernel32.dll", SetLastError = true, EntryPoint = "SetInformationJobObject")]
    private static extern bool SetPort(SafeFileHandle job, int kind, ref CompletionPort port, uint size);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetQueuedCompletionStatus(SafeFileHandle port, out uint message, out UIntPtr key, out IntPtr overlapped, uint timeout);
    public static bool MemoryLimitHit(SafeFileHandle job) {
        SafeFileHandle port;
        if (!ports.TryGetValue(job.DangerousGetHandle(), out port)) return false;
        uint message; UIntPtr key; IntPtr overlapped;
        bool hit = false;
        while (GetQueuedCompletionStatus(port, out message, out key, out overlapped, 0)) {
            if (message == 10) hit = true;
        }
        return hit;
    }
    public static void Close(SafeFileHandle job) {
        SafeFileHandle port;
        var key = job.DangerousGetHandle();
        if (ports.TryGetValue(key, out port)) { ports.Remove(key); port.Dispose(); }
        job.Dispose();
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct MemoryUsage { public ulong Current, Peak; }
    [DllImport("kernel32.dll", SetLastError = true, EntryPoint = "QueryInformationJobObject")]
    private static extern bool QueryMemory(SafeFileHandle job, int kind, out MemoryUsage usage, uint size, IntPtr returned);
    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool TerminateJobObject(SafeFileHandle job, uint exitCode);
    public static ulong CurrentCommitted(SafeFileHandle job) {
        MemoryUsage usage;
        if (!QueryMemory(job, 28, out usage, (uint)Marshal.SizeOf(typeof(MemoryUsage)), IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return usage.Current;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct Security { public int Size; public IntPtr Descriptor; public int Inherit; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct Startup {
        public int Size; public string Reserved, Desktop, Title;
        public uint X, Y, XSize, YSize, XChars, YChars, Fill, Flags;
        public short Show, ReservedSize; public IntPtr ReservedPtr, Input, Output, Error;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct ProcessInfo { public IntPtr Process, Thread; public uint Pid, Tid; }
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern SafeFileHandle CreateFile(string name, uint access, uint share, ref Security security, uint creation, uint flags, IntPtr template);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool CreateProcess(string app, StringBuilder command, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string cwd, ref Startup startup, out ProcessInfo info);
    [DllImport("kernel32.dll")] private static extern uint ResumeThread(IntPtr thread);
    [DllImport("kernel32.dll")] private static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll")] private static extern bool TerminateProcess(IntPtr handle, uint code);
    public static Process Start(string file, string arguments, string cwd, string stdout, string stderr, ulong memoryBytes, uint priority, out SafeFileHandle job) {
        var security = new Security { Size = Marshal.SizeOf(typeof(Security)), Inherit = 1 };
        job = null;
        using (var output = CreateFile(stdout, 0x40000000, 3, ref security, 2, 0x80, IntPtr.Zero))
        using (var error = CreateFile(stderr, 0x40000000, 3, ref security, 2, 0x80, IntPtr.Zero))
        using (var input = CreateFile("NUL", 0x80000000, 3, ref security, 3, 0x80, IntPtr.Zero)) {
            if (output.IsInvalid || error.IsInvalid || input.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            var startup = new Startup { Size = Marshal.SizeOf(typeof(Startup)), Flags = 0x100, Input = input.DangerousGetHandle(), Output = output.DangerousGetHandle(), Error = error.DangerousGetHandle() };
            ProcessInfo info;
            if (!CreateProcess(file, new StringBuilder("\"" + file + "\" " + arguments), IntPtr.Zero, IntPtr.Zero, true, 0x08000004 | priority, IntPtr.Zero, cwd, ref startup, out info))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            try {
                var process = Process.GetProcessById((int)info.Pid);
                var retainedHandle = process.Handle;
                job = Attach(process, memoryBytes, priority);
                if (ResumeThread(info.Thread) == uint.MaxValue) throw new Win32Exception(Marshal.GetLastWin32Error());
                return process;
            } catch {
                TerminateProcess(info.Process, 1);
                if (job != null) Close(job);
                throw;
            } finally { CloseHandle(info.Thread); CloseHandle(info.Process); }
        }
    }

    public static SafeFileHandle Attach(Process process, ulong memoryBytes, uint priority) {
        var job = CreateJobObject(IntPtr.Zero, null);
        try {
            if (job.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            var limits = new ExtendedLimit { Basic = new BasicLimit { Flags = JOB_OBJECT_LIMIT_PRIORITY_CLASS | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, Priority = priority }, JobLimit = new UIntPtr(memoryBytes) };
            if (!SetInformationJobObject(job, 9, ref limits, (uint)Marshal.SizeOf(typeof(ExtendedLimit))))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            var port = CreateIoCompletionPort(new IntPtr(-1), IntPtr.Zero, UIntPtr.Zero, 1);
            if (port.IsInvalid) { port.Dispose(); throw new Win32Exception(Marshal.GetLastWin32Error()); }
            var association = new CompletionPort { Port = port.DangerousGetHandle() };
            if (!SetPort(job, 7, ref association, (uint)Marshal.SizeOf(typeof(CompletionPort)))) {
                port.Dispose(); throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            ports.Add(job.DangerousGetHandle(), port);
            if (!AssignProcessToJobObject(job, process.Handle))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            return job;
        } catch {
            Close(job);
            throw;
        }
    }
}
'@
    }
}

# 짧은 작업의 초기 메모리 고점을 타입 컴파일 중 놓치지 않도록 프로세스 기동 전에 준비한다.
Initialize-EvalPrioritySupport

function New-EvalPriorityJob([Diagnostics.Process]$Process, [long]$MemoryLimitMB = 4096, [string]$Priority = 'BelowNormal') {
    [dupesiftEvalPriority]::Attach($Process, [uint64]($MemoryLimitMB * 1MB), $(if ($Priority -eq 'Idle') { 0x40 } else { 0x4000 }))
}

# 실행 전에 Job에 넣어 초기 자식까지 같은 제한을 상속시킨다.
function Start-LimitedProcess {
    param([string]$File, [string]$Arguments, [string]$Cwd, [string]$Log, [long]$MemoryLimitMB = 4096, [string]$Priority = 'BelowNormal', [string]$ErrorLog = "$Log.stderr")
    $exe = (Get-Command $File -CommandType Application -ErrorAction Stop).Source
    $job = $null
    $proc = [dupesiftEvalPriority]::Start($exe, $Arguments, $Cwd, $Log, $ErrorLog, [uint64]($MemoryLimitMB * 1MB), $(if ($Priority -eq 'Idle') { 0x40 } else { 0x4000 }), [ref]$job)
    [pscustomobject]@{ Process = $proc; Job = $job }
}

function Write-JobMemoryState {
    param($Job, [string]$Path, [long]$MemoryLimitMB, [int]$MemoryWarningPercent = 75, [string]$FailureReason = '')
    $current = [dupesiftEvalPriority]::CurrentCommitted($Job)
    $peak = [dupesiftEvalPriority]::PeakCommitted($Job)
    if ([dupesiftEvalPriority]::MemoryLimitHit($Job)) { $FailureReason = 'memory-hard-limit' }
    if (-not $FailureReason -and $peak -ge ($MemoryLimitMB * 1MB * $MemoryWarningPercent / 100)) {
        $FailureReason = 'memory-warning-threshold'
    }
    $state = [ordered]@{
        sampled_at = [DateTime]::UtcNow.ToString('o')
        limit_bytes = $MemoryLimitMB * 1MB
        warning_percent = $MemoryWarningPercent
        current_committed_bytes = $current
        peak_committed_bytes = $peak
        failure_reason = $FailureReason
    }
    # Each writer gets a unique sibling temp file; a fixed .tmp name races when
    # independent samplers publish memory snapshots at the same time.
    $temporary = "$Path.$([guid]::NewGuid().ToString('N')).tmp"
    try {
        $state | ConvertTo-Json | Set-Content -Encoding UTF8 $temporary
        Move-Item -LiteralPath $temporary -Destination $Path -Force
    } finally {
        Remove-Item -LiteralPath $temporary -Force -ErrorAction SilentlyContinue
    }
    [pscustomobject]$state
}
