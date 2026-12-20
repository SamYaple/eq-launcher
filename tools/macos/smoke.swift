// Run the actual launcher from the read-only image, without game data,
// accessibility automation, captured screen contents or network access.
import Foundation
import CoreGraphics
import Darwin

let binary = CommandLine.arguments[1]
let expected = CommandLine.arguments[2]
let home = CommandLine.arguments[3]

func launch(_ args: [String], output: Pipe? = nil) throws -> Process {
    let child = Process()
    child.executableURL = URL(fileURLWithPath: "/usr/bin/sandbox-exec")
    // Allow the WindowServer and other local macOS services. Block TCP/UDP
    // including the launcher's ordinary background inventory refresh.
    let policy = #"(version 1)(allow default)(deny network-outbound (remote ip "*:*"))"#
    child.arguments = ["-p", policy, binary] + args
    child.environment = [
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "HOME": home, "CFFIXED_USER_HOME": home,
        "XDG_CONFIG_HOME": home + "/config", "TMPDIR": home + "/"
    ]
    child.currentDirectoryURL = URL(fileURLWithPath: home)
    if let pipe = output { child.standardOutput = pipe }
    try child.run()
    return child
}

func stop(_ child: Process) {
    guard child.isRunning else { return }
    child.terminate()
    for _ in 0..<30 {
        if !child.isRunning { return }
        Thread.sleep(forTimeInterval: 0.1)
    }
    if child.isRunning { kill(child.processIdentifier, SIGKILL) }
    child.waitUntilExit()
}

func visibleWindow(_ pid: pid_t) -> Bool {
    guard let windows = CGWindowListCopyWindowInfo(
        [.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID
    ) as? [[String: Any]] else { return false }
    return windows.contains { window in
        guard let owner = window[kCGWindowOwnerPID as String] as? NSNumber,
              owner.int32Value == pid,
              let layer = window[kCGWindowLayer as String] as? NSNumber,
              layer.intValue == 0,
              let bounds = window[kCGWindowBounds as String] as? [String: NSNumber],
              let width = bounds["Width"], let height = bounds["Height"]
        else { return false }
        return width.intValue >= 320 && height.intValue >= 240
    }
}

enum SmokeFailure: Error {
    case versionMismatch, launcherExited, noVisibleWindow
}

func smoke() throws {
    let pipe = Pipe()
    let version = try launch(["--version"], output: pipe)
    defer { stop(version) }
    for _ in 0..<200 {
        if !version.isRunning { break }
        Thread.sleep(forTimeInterval: 0.1)
    }
    guard !version.isRunning, version.terminationStatus == 0,
          pipe.fileHandleForReading.readDataToEndOfFile() == Data((expected + "\n").utf8)
    else { throw SmokeFailure.versionMismatch }
    print(expected)

    guard CGSessionCopyCurrentDictionary() != nil else {
        print("::warning::No logged-in macOS GUI session. Skipping the window check.")
        return
    }
    let gui = try launch([])
    defer { stop(gui) }
    for _ in 0..<200 {
        guard gui.isRunning else { throw SmokeFailure.launcherExited }
        if visibleWindow(gui.processIdentifier) {
            Thread.sleep(forTimeInterval: 1)
            guard gui.isRunning, visibleWindow(gui.processIdentifier)
            else { throw SmokeFailure.launcherExited }
            print("Verified a visible launcher window with isolated settings and networking blocked.")
            return
        }
        Thread.sleep(forTimeInterval: 0.1)
    }
    throw SmokeFailure.noVisibleWindow
}

do {
    try smoke()
} catch {
    print("::error::Mounted EQ Launcher smoke test failed: \(error)")
    exit(1)
}
