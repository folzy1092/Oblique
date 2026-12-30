// SPDX-License-Identifier: GPL-3.0-or-later
// Never request pixels, window titles, keyboard events or accessibility access.
import AppKit
import CoreGraphics
import Foundation

let args = CommandLine.arguments
let quit = args.count == 5 && args[2] == "--quit"
guard args.count == 2 || quit, let pid = Int32(args[1]), pid > 0,
      let windows = CGWindowListCopyWindowInfo(
        [.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID
      ) as? [NSDictionary] else { exit(2) }

for window in windows {
    guard (window[kCGWindowOwnerPID] as? NSNumber)?.int32Value == pid,
          (window[kCGWindowLayer] as? NSNumber)?.intValue == 0,
          let alpha = window[kCGWindowAlpha] as? NSNumber, alpha.doubleValue > 0,
          let bounds = window[kCGWindowBounds] as? NSDictionary,
          let rect = CGRect(dictionaryRepresentation: bounds as CFDictionary)
    else { continue }

    // Ignore helper windows, off-display frames and tiny slivers at a screen edge.
    let visible = rect.intersection(CGDisplayBounds(CGMainDisplayID()))
    guard !visible.isNull && visible.width >= 560 && visible.height >= 360 else { continue }
    if !quit { exit(0) }

    // Ask only the just-observed instance to quit normally. Python waits for
    // the original child and checks its exit status before allowing a restart.
    let expected = URL(fileURLWithPath: args[4]).resolvingSymlinksInPath()
    guard let app = NSRunningApplication(processIdentifier: pid),
          !app.isTerminated, app.processIdentifier == pid,
          app.bundleIdentifier == args[3],
          app.executableURL?.resolvingSymlinksInPath() == expected,
          app.terminate() else { exit(3) }
    exit(0)
}
exit(1)
