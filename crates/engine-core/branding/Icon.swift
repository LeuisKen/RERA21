// Run from this directory with swift draw.swift on macOS.
import AppKit
func color(_ rgb:Int) -> NSColor {
    NSColor(srgbRed:CGFloat(rgb>>16)/255, green:CGFloat((rgb>>8)&255)/255, blue:CGFloat(rgb&255)/255, alpha:1)
}
func fill(_ path:NSBezierPath, _ top:Int, _ bottom:Int) {
    NSGradient(starting:color(top),ending:color(bottom))!.draw(in:path,angle:90)
}
func polygon(_ p:[CGFloat]) -> NSBezierPath {
    let b=NSBezierPath()
    for i in stride(from:0,to:p.count,by:2) {
        let pt=NSPoint(x:p[i],y:p[i+1])
        if i==0 {b.move(to:pt)} else {b.line(to:pt)}
    }
    b.close()
    return b
}
func draw(_ file:String, _ w:Int, _ h:Int, _ scale:Int, _ body:()->Void) {
    let rep=NSBitmapImageRep(bitmapDataPlanes:nil,pixelsWide:w*scale,pixelsHigh:h*scale,bitsPerSample:8,samplesPerPixel:4,hasAlpha:true,isPlanar:false,colorSpaceName:.deviceRGB,bytesPerRow:0,bitsPerPixel:0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current=NSGraphicsContext(bitmapImageRep:rep)!
    let ctx=NSGraphicsContext.current!.cgContext
    ctx.scaleBy(x:CGFloat(scale),y:CGFloat(scale))
    ctx.translateBy(x:0,y:CGFloat(h))
    ctx.scaleBy(x:1,y:-1)
    body()
    NSGraphicsContext.restoreGraphicsState()
    try! rep.representation(using:.png,properties:[:])!.write(to:URL(fileURLWithPath:file))
}
func star(_ outer: CGFloat) -> NSBezierPath {
    var points = [CGFloat]()
    for i in 0..<10 {
        let t = CGFloat(i) * .pi / 5
        let r = i.isMultiple(of:2) ? outer : outer*0.417
        points += [512+r*sin(t),554-r*cos(t)]
    }
    return polygon(points)
}
func shell(_ edge: CGFloat) -> NSBezierPath {
    NSBezierPath(roundedRect:NSMakeRect(edge,edge,1024-edge*2,1024-edge*2),xRadius:285-edge,yRadius:285-edge)
}
draw("Icon.png",1024,1024,1) {
    fill(shell(100),0x6a5868,0x090916)
    let back=shell(105)
    NSGradient(colors:[color(0x47090c),color(0x100b16),color(0x061022),color(0x270e43)])!.draw(in:back,angle:24)
    NSGradient(starting:NSColor.clear,ending:NSColor.black.withAlphaComponent(0.62))!.draw(in:back,angle:90)
    let a=polygon([194,775,401,255,623,255,830,775,644,775,611,688,413,688,380,775])
    NSGraphicsContext.saveGraphicsState()
    let shadow=NSShadow()
    shadow.shadowOffset=NSMakeSize(0,-19)
    shadow.shadowBlurRadius=22
    shadow.shadowColor=NSColor.black
    shadow.set()
    fill(a,0xffffff,0x544e55)
    NSGraphicsContext.restoreGraphicsState()
    let face=polygon([217,759,412,271,612,271,807,759,655,759,622,672,402,672,369,759])
    NSGradient(colors:[0xfffffc,0xc0c3cb,0x838695,0xe3e4e5,0x8c8b93,0x514e58,0x999499].map(color))!.draw(in:face,angle:90)
    fill(polygon([194,775,401,255,412,271,217,759]),0xe6e4e1,0x88848b)
    fill(polygon([623,255,830,775,807,759,612,271]),0xffffff,0xc2b9c2)
    fill(polygon([194,775,217,759,369,759,380,775]),0x514850,0xbcbac2)
    fill(polygon([644,775,655,759,807,759,830,775]),0x514850,0xbcbac2)
    fill(star(206),0x080911,0x080811)
    fill(star(151),0xff5735,0xb00017)
    fill(polygon([512,403,512,554,475,503]),0xffb26c,0xff3117)
    fill(polygon([512,554,656,507,572,573,601,676]),0xf11212,0x880012)
    fill(polygon([512,554,423,676,452,573]),0xf9271a,0xfd0614)
}
