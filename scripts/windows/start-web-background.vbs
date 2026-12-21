Set FSO = CreateObject("Scripting.FileSystemObject")
' This script lives in scripts\windows; the repository root is two levels up.
strDir = FSO.GetParentFolderName(FSO.GetParentFolderName(FSO.GetParentFolderName(WScript.ScriptFullName)))
Set WshShell = CreateObject("WScript.Shell")
WshShell.CurrentDirectory = strDir
strExe = strDir & "\target\release\dupesift-server.exe"
WshShell.Run """" & strExe & """", 0, False
Set WshShell = Nothing
Set FSO = Nothing
