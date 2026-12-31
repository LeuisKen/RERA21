import Foundation

// winit calls UIApplicationMain itself inside EventLoop::run_app, so this
// file intentionally uses top-level execution instead of @main / @UIApplicationMain.
let fileManager = FileManager.default
guard let documentsURL = fileManager.urls(for: .documentDirectory, in: .userDomainMask).first else {
    fatalError("RERA21: unable to resolve app Documents directory")
}

let dataURL = documentsURL.appendingPathComponent("RERA21", isDirectory: true)
do {
    try fileManager.createDirectory(at: dataURL, withIntermediateDirectories: true)
} catch {
    NSLog("RERA21 warning: failed to create data dir \(dataURL.path): \(error.localizedDescription)")
}

/// Rewrite any stale app-container UUIDs inside `game-data/sources.json` to
/// the current sandbox `Documents` path. iOS rotates the container UUID across
/// reinstalls and updates, which otherwise breaks stored `Source::Folder` paths.
private func relocateSandboxContainerPaths(in dataURL: URL, liveDocumentsPath: String) {
    let sourcesURL = dataURL.appendingPathComponent("game-data/sources.json")
    guard let raw = try? String(contentsOf: sourcesURL, encoding: .utf8) else {
        return
    }
    let pattern = #"(?:/private)?/[^"\\]+/Containers/Data/Application/[0-9A-Fa-f-]+/Documents"#
    guard let regex = try? NSRegularExpression(pattern: pattern) else {
        return
    }
    let range = NSRange(raw.startIndex..<raw.endIndex, in: raw)
    let template = NSRegularExpression.escapedTemplate(for: liveDocumentsPath)
    let updated = regex.stringByReplacingMatches(in: raw, range: range, withTemplate: template)
    guard updated != raw else {
        return
    }
    do {
        try updated.write(to: sourcesURL, atomically: true, encoding: .utf8)
        NSLog("RERA21: updated relocated sandbox paths in sources.json")
    } catch {
        NSLog("RERA21 warning: failed to update sources.json: \(error.localizedDescription)")
    }
}

setenv("RERA21_CONFIG_DIR", dataURL.path, 1)
setenv("RERA21_SAVE_DIR", dataURL.path, 1)
NSLog("RERA21 sandbox data dir: \(dataURL.path)")

relocateSandboxContainerPaths(in: dataURL, liveDocumentsPath: documentsURL.resolvingSymlinksInPath().path)
PlatformBridge.restoreSecurityScopedBookmarks()
FontResolver.configureEnvironment()
AudioSessionManager.shared.configure()

rera21_ios_main()
