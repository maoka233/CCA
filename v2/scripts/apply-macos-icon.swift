// Local installation helper, not an application runtime dependency.
// Keep CCA's transparent silhouette when macOS adds a rounded-square backing
// to a bundled legacy ICNS. Set only this app's Finder custom icon, like Get Info.
import AppKit
import Foundation

guard CommandLine.arguments.count == 3 else {
    fputs("Usage: apply-macos-icon.swift /path/CCA.app /path/transparent-icon.png\n", stderr)
    exit(2)
}
let appPath = URL(fileURLWithPath: CommandLine.arguments[1]).standardizedFileURL.path
let iconPath = CommandLine.arguments[2]
guard let bundle = Bundle(path: appPath), bundle.bundleIdentifier == "dev.cca.desktop" else {
    fputs("Target is not a CCA application bundle\n", stderr)
    exit(2)
}
guard let image = NSImage(contentsOfFile: iconPath) else {
    fputs("Cannot load the transparent CCA icon\n", stderr)
    exit(2)
}
image.isTemplate = false
guard NSWorkspace.shared.setIcon(image, forFile: appPath, options: []) else {
    fputs("Could not assign the CCA custom Finder icon\n", stderr)
    exit(1)
}
print("Applied transparent CCA Finder icon: \(appPath)")
