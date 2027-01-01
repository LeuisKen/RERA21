import Foundation
import UIKit
import UniformTypeIdentifiers

enum PlatformBridge {
    private static let bookmarksKey = "rera21.securityScopedBookmarks"

    static func restoreSecurityScopedBookmarks() {
        guard let rawList = UserDefaults.standard.array(forKey: bookmarksKey) as? [Data],
              !rawList.isEmpty
        else {
            return
        }
        var refreshed: [Data] = []
        var seenPaths = Set<String>()
        var changed = false
        for data in rawList {
            var isStale = false
            guard let url = try? URL(
                resolvingBookmarkData: data,
                options: [],
                relativeTo: nil,
                bookmarkDataIsStale: &isStale
            ) else {
                changed = true
                continue
            }
            guard seenPaths.insert(url.path).inserted else {
                changed = true
                continue
            }
            if url.startAccessingSecurityScopedResource() {
                DocumentPickerCoordinator.securityScopedURLs.append(url)
            }
            if isStale, let updated = try? url.bookmarkData(
                options: .minimalBookmark,
                includingResourceValuesForKeys: nil,
                relativeTo: nil
            ) {
                refreshed.append(updated)
                changed = true
            } else {
                refreshed.append(data)
            }
        }
        if changed {
            UserDefaults.standard.set(refreshed, forKey: bookmarksKey)
        }
    }

    fileprivate static func persistSecurityScopedBookmark(for url: URL) {
        guard let newData = try? url.bookmarkData(
            options: .minimalBookmark,
            includingResourceValuesForKeys: nil,
            relativeTo: nil
        ) else {
            return
        }
        var kept: [Data] = []
        if let existing = UserDefaults.standard.array(forKey: bookmarksKey) as? [Data] {
            for data in existing {
                var isStale = false
                if let resolved = try? URL(
                    resolvingBookmarkData: data,
                    options: [],
                    relativeTo: nil,
                    bookmarkDataIsStale: &isStale
                ), resolved.path != url.path {
                    kept.append(data)
                }
            }
        }
        kept.append(newData)
        UserDefaults.standard.set(kept, forKey: bookmarksKey)
    }
}

private final class DocumentPickerCoordinator: NSObject, UIDocumentPickerDelegate {
    static var active: DocumentPickerCoordinator?
    static var securityScopedURLs: [URL] = []

    private var pickingFolder = false

    func present(folder: Bool, zipOnly: Bool) {
        guard Self.active == nil else { return }
        guard let root = SceneDelegate.shared?.window?.rootViewController else {
            NSLog("RERA21 picker: rootViewController unavailable")
            return
        }
        var presenter = root
        while let next = presenter.presentedViewController {
            presenter = next
        }

        pickingFolder = folder
        let picker: UIDocumentPickerViewController
        if folder {
            picker = UIDocumentPickerViewController(forOpeningContentTypes: [.folder], asCopy: false)
        } else {
            let types: [UTType] = zipOnly ? [.zip] : [.zip, .data, .item]
            picker = UIDocumentPickerViewController(forOpeningContentTypes: types, asCopy: true)
        }
        picker.allowsMultipleSelection = false
        picker.delegate = self
        Self.active = self
        presenter.present(picker, animated: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        defer { Self.active = nil }
        guard let url = urls.first else { return }
        if url.startAccessingSecurityScopedResource() {
            Self.securityScopedURLs.append(url)
            if pickingFolder {
                PlatformBridge.persistSecurityScopedBookmark(for: url)
            }
        }
        let path = url.path
        NSLog("RERA21 picker selected: \(path)")
        path.withCString { ptr in
            rera21_ios_deliver_picked_path(ptr)
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        Self.active = nil
    }
}

@_cdecl("rera21_ios_paste_text")
public func rera21_ios_paste_text(_ outBuf: UnsafeMutablePointer<UInt8>?, _ bufCap: UInt32) -> Int32 {
    var result = ""
    let read = {
        result = UIPasteboard.general.string ?? ""
    }
    if Thread.isMainThread {
        read()
    } else {
        DispatchQueue.main.sync(execute: read)
    }
    let bytes = Array(result.utf8)
    guard let outBuf else {
        return Int32(bytes.count)
    }
    let count = min(bytes.count, Int(bufCap))
    if count > 0 {
        bytes.withUnsafeBufferPointer { src in
            if let base = src.baseAddress {
                outBuf.update(from: base, count: count)
            }
        }
    }
    return Int32(count)
}

@_cdecl("rera21_ios_open_website")
public func rera21_ios_open_website() -> Bool {
    let open = {
        guard let url = URL(string: "https://rera21.org/"),
              UIApplication.shared.canOpenURL(url) else { return false }
        UIApplication.shared.open(url, options: [:])
        return true
    }
    if Thread.isMainThread {
        return open()
    }
    return DispatchQueue.main.sync(execute: open)
}

@_cdecl("rera21_ios_pick_path")
public func rera21_ios_pick_path(_ folder: Bool, _ zipOnly: Bool) {
    DispatchQueue.main.async {
        let coordinator = DocumentPickerCoordinator()
        coordinator.present(folder: folder, zipOnly: zipOnly)
    }
}
