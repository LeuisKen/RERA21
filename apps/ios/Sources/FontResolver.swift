import CoreText
import Foundation

enum FontResolver {
    static func configureEnvironment() {
        // Only point RERA21_FONT at an explicitly bundled custom font; do NOT
        // point swash at Apple's CorePrivate PingFangUI.ttc (hvgl-only outlines
        // that swash parses without failing yet rasterizes to blank glyphs).
        if let customPath = bundledFontPath() {
            setenv("RERA21_FONT", customPath, 1)
            NSLog("RERA21 custom bundled font: \(customPath)")
        } else {
            unsetenv("RERA21_FONT")
            unsetenv("RERA21_FONT_BOLD")
            NSLog("RERA21 font backend: CoreText (PingFangSC-Regular / PingFangSC-Semibold)")
        }
        runSelfTest()
    }

    private static func runSelfTest() {
        var left: Int32 = 0
        var top: Int32 = 0
        var width: UInt32 = 0
        var height: UInt32 = 0
        let sample: UInt32 = 0x7EA2 // '红'
        let needed = rera21_ios_font_rasterize(
            false,
            sample,
            24,
            &left,
            &top,
            &width,
            &height,
            nil,
            0
        )
        guard needed > 0 else {
            NSLog("RERA21 font self-test FAILED: rasterize size=\(needed)")
            return
        }
        var buf = [UInt8](repeating: 0, count: Int(needed))
        let written = buf.withUnsafeMutableBufferPointer { raw in
            rera21_ios_font_rasterize(
                false,
                sample,
                24,
                &left,
                &top,
                &width,
                &height,
                raw.baseAddress,
                UInt32(raw.count)
            )
        }
        let nonZero = buf.filter { $0 > 0 }.count
        NSLog("RERA21 font self-test '红' 24px: written=\(written) \(width)x\(height) nz=\(nonZero)")
    }

    private static func bundledFontPath() -> String? {
        for ext in ["ttc", "ttf", "otf"] {
            if let urls = Bundle.main.urls(forResourcesWithExtension: ext, subdirectory: nil) {
                if let match = urls.first(where: { FileManager.default.isReadableFile(atPath: $0.path) }) {
                    return match.path
                }
            }
        }
        return nil
    }
}
