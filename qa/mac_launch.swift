// SPDX-License-Identifier: GPL-3.0-or-later
// One metadata check. Never request pixels, window titles or accessibility access.
import CoreGraphics
import Foundation

guard CommandLine.arguments.count == 2, let pid = Int32(CommandLine.arguments[1]), pid > 0,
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
    if !visible.isNull && visible.width >= 320 && visible.height >= 240 { exit(0) }
}
exit(1)
