import AppKit
// Asks the app PID to quit, as the Dock's Quit does (an Apple event from the system, no permission needed).
let pid = pid_t(CommandLine.arguments[1])!
exit(NSRunningApplication(processIdentifier: pid)?.terminate() == true ? 0 : 1)
