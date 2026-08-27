Set sh = CreateObject("WScript.Shell")
sh.CurrentDirectory = "F:\datachain\pks-db\benches"
sh.Run "cmd /c nightly_plan36.bat 50", 0, False
