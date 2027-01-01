import CoreGraphics
import CoreText
import Foundation

private final class CoreTextFontCache {
    static let shared = CoreTextFontCache()

    private struct Key: Hashable {
        let bold: Bool
        let sizeKey: Int
    }

    private let lock = NSLock()
    private var cache: [Key: CTFont] = [:]

    func font(bold: Bool, size: CGFloat) -> CTFont {
        let clamped = max(1.0, size)
        let key = Key(bold: bold, sizeKey: Int((clamped * 4.0).rounded()))
        lock.lock()
        if let existing = cache[key] {
            lock.unlock()
            return existing
        }
        lock.unlock()

        let created = makeBaseFont(bold: bold, size: clamped)
        lock.lock()
        cache[key] = created
        lock.unlock()
        return created
    }

    func resolveGlyph(bold: Bool, scalar: Unicode.Scalar, size: CGFloat) -> (CTFont, CGGlyph)? {
        let base = font(bold: bold, size: size)
        let text = String(scalar)
        let utf16 = Array(text.utf16)
        if utf16.isEmpty {
            return nil
        }
        var glyphs = [CGGlyph](repeating: 0, count: utf16.count)
        if CTFontGetGlyphsForCharacters(base, utf16, &glyphs, utf16.count), glyphs[0] != 0 {
            return (base, glyphs[0])
        }
        let cfStr = text as CFString
        let fallback = CTFontCreateForString(base, cfStr, CFRangeMake(0, utf16.count))
        glyphs = [CGGlyph](repeating: 0, count: utf16.count)
        if CTFontGetGlyphsForCharacters(fallback, utf16, &glyphs, utf16.count), glyphs[0] != 0 {
            return (fallback, glyphs[0])
        }
        return nil
    }

    private func makeBaseFont(bold: Bool, size: CGFloat) -> CTFont {
        let names = bold
            ? ["PingFangSC-Semibold", "PingFangSC-Medium", "STHeitiSC-Medium", "HiraginoSansGB-W6"]
            : ["PingFangSC-Regular", "STHeitiSC-Light", "HiraginoSansGB-W3"]
        let probe: [UniChar] = [0x4E2D] // '中'
        for name in names {
            let candidate = CTFontCreateWithName(name as CFString, size, nil)
            var gid: CGGlyph = 0
            if CTFontGetGlyphsForCharacters(candidate, probe, &gid, 1), gid != 0 {
                return candidate
            }
        }
        let uiType: CTFontUIFontType = bold ? .emphasizedSystem : .system
        if let localized = CTFontCreateUIFontForLanguage(uiType, size, "zh-Hans" as CFString) {
            return localized
        }
        if let system = CTFontCreateUIFontForLanguage(uiType, size, nil) {
            return system
        }
        return CTFontCreateWithName("Helvetica" as CFString, size, nil)
    }
}

@_cdecl("rera21_ios_font_metrics")
public func rera21_ios_font_metrics(
    _ bold: Bool,
    _ ppem: Float,
    _ outAscent: UnsafeMutablePointer<Float>?,
    _ outDescent: UnsafeMutablePointer<Float>?
) {
    let base = CoreTextFontCache.shared.font(bold: bold, size: CGFloat(ppem))
    outAscent?.pointee = Float(CTFontGetAscent(base))
    outDescent?.pointee = Float(CTFontGetDescent(base))
}

@_cdecl("rera21_ios_font_has_glyph")
public func rera21_ios_font_has_glyph(_ bold: Bool, _ codepoint: UInt32) -> Bool {
    guard let scalar = Unicode.Scalar(codepoint) else { return false }
    return CoreTextFontCache.shared.resolveGlyph(bold: bold, scalar: scalar, size: 16.0) != nil
}

@_cdecl("rera21_ios_font_advance")
public func rera21_ios_font_advance(
    _ bold: Bool,
    _ codepoint: UInt32,
    _ size: Float,
    _ outAdvance: UnsafeMutablePointer<Float>?
) -> Bool {
    guard let scalar = Unicode.Scalar(codepoint),
          let (usedFont, gid) = CoreTextFontCache.shared.resolveGlyph(
              bold: bold,
              scalar: scalar,
              size: CGFloat(max(1.0, size))
          )
    else {
        return false
    }
    var glyph = gid
    var adv = CGSize.zero
    CTFontGetAdvancesForGlyphs(usedFont, .horizontal, &glyph, &adv, 1)
    outAdvance?.pointee = Float(adv.width)
    return true
}

@_cdecl("rera21_ios_font_rasterize")
public func rera21_ios_font_rasterize(
    _ bold: Bool,
    _ codepoint: UInt32,
    _ ppem: UInt32,
    _ outLeft: UnsafeMutablePointer<Int32>?,
    _ outTop: UnsafeMutablePointer<Int32>?,
    _ outWidth: UnsafeMutablePointer<UInt32>?,
    _ outHeight: UnsafeMutablePointer<UInt32>?,
    _ outBuf: UnsafeMutablePointer<UInt8>?,
    _ bufCap: UInt32
) -> Int32 {
    guard let scalar = Unicode.Scalar(codepoint),
          let (usedFont, gid) = CoreTextFontCache.shared.resolveGlyph(
              bold: bold,
              scalar: scalar,
              size: CGFloat(max(1, ppem))
          )
    else {
        return -1
    }
    var glyph = gid
    var bbox = CGRect.zero
    CTFontGetBoundingRectsForGlyphs(usedFont, .horizontal, &glyph, &bbox, 1)
    guard bbox.origin.x.isFinite,
          bbox.origin.y.isFinite,
          bbox.size.width.isFinite,
          bbox.size.height.isFinite
    else {
        return -1
    }
    if bbox.isEmpty || bbox.width <= 0 || bbox.height <= 0 {
        outLeft?.pointee = 0
        outTop?.pointee = 0
        outWidth?.pointee = 0
        outHeight?.pointee = 0
        return 0
    }
    let minX = Int(floor(bbox.minX)) - 1
    let minY = Int(floor(bbox.minY)) - 1
    let maxX = Int(ceil(bbox.maxX)) + 1
    let maxY = Int(ceil(bbox.maxY)) + 1
    let w = max(1, maxX - minX)
    let h = max(1, maxY - minY)
    guard w <= 4096, h <= 4096 else {
        return -1
    }
    let needed = w * h
    outLeft?.pointee = Int32(minX)
    outTop?.pointee = Int32(maxY)
    outWidth?.pointee = UInt32(w)
    outHeight?.pointee = UInt32(h)

    guard let outBuf, Int(bufCap) >= needed else {
        return Int32(needed)
    }

    outBuf.initialize(repeating: 0, count: needed)
    let colorSpace = CGColorSpaceCreateDeviceGray()
    guard let ctx = CGContext(
        data: outBuf,
        width: w,
        height: h,
        bitsPerComponent: 8,
        bytesPerRow: w,
        space: colorSpace,
        bitmapInfo: CGImageAlphaInfo.alphaOnly.rawValue
    ) else {
        return -1
    }
    ctx.setAllowsAntialiasing(true)
    ctx.setShouldAntialias(true)
    ctx.setAllowsFontSmoothing(false)
    var pos = CGPoint(x: -CGFloat(minX), y: -CGFloat(minY))
    CTFontDrawGlyphs(usedFont, &glyph, &pos, 1, ctx)
    return Int32(needed)
}
