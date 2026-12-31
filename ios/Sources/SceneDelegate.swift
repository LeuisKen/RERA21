import UIKit

/// Bridges iOS 27's mandatory UIScene lifecycle to winit 0.30.13, which creates
/// its `WinitUIWindow` without a `UIWindowScene` and listens for legacy
/// `UIApplication` lifecycle notifications.
final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    static weak var shared: SceneDelegate?
    fileprivate static weak var pendingWindow: UIWindow?

    var window: UIWindow?
    private weak var activeScene: UIWindowScene?
    private var postedResumedForScene = false

    func scene(
        _ scene: UIScene,
        willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let windowScene = scene as? UIWindowScene else { return }
        Self.shared = self
        activeScene = windowScene
        if let pending = Self.pendingWindow {
            attach(window: pending, to: windowScene)
        }
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        guard let windowScene = scene as? UIWindowScene else { return }
        Self.shared = self
        activeScene = windowScene
        if let pending = Self.pendingWindow {
            attach(window: pending, to: windowScene)
        }
        if !postedResumedForScene {
            postedResumedForScene = true
            NotificationCenter.default.post(
                name: UIApplication.didBecomeActiveNotification,
                object: UIApplication.shared
            )
        }
    }

    func sceneWillResignActive(_ scene: UIScene) {
        postedResumedForScene = false
        NotificationCenter.default.post(
            name: UIApplication.willResignActiveNotification,
            object: UIApplication.shared
        )
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        NotificationCenter.default.post(
            name: UIApplication.didEnterBackgroundNotification,
            object: UIApplication.shared
        )
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        NotificationCenter.default.post(
            name: UIApplication.willEnterForegroundNotification,
            object: UIApplication.shared
        )
    }

    func windowScene(
        _ windowScene: UIWindowScene,
        didUpdate previousCoordinateSpace: UICoordinateSpace,
        interfaceOrientation previousInterfaceOrientation: UIInterfaceOrientation,
        traitCollection previousTraitCollection: UITraitCollection
    ) {
        guard let winitWindow = self.window else { return }
        let bounds = windowScene.coordinateSpace.bounds
        winitWindow.frame = bounds
        if let rootView = winitWindow.rootViewController?.view {
            rootView.frame = bounds
            rootView.contentScaleFactor = windowScene.screen.scale
            rootView.setNeedsLayout()
        }
    }

    fileprivate func attach(view: UIView) {
        guard let winitWindow = view.window else {
            NSLog("RERA21 SceneDelegate: UIView has no UIWindow yet")
            return
        }
        if let windowScene = activeScene {
            attach(window: winitWindow, to: windowScene)
        } else {
            Self.pendingWindow = winitWindow
        }
    }

    private func attach(window winitWindow: UIWindow, to windowScene: UIWindowScene) {
        Self.pendingWindow = nil
        if winitWindow.windowScene !== windowScene {
            winitWindow.windowScene = windowScene
        }
        let bounds = windowScene.coordinateSpace.bounds
        winitWindow.frame = bounds
        if let rootView = winitWindow.rootViewController?.view {
            rootView.frame = bounds
            rootView.contentScaleFactor = windowScene.screen.scale
        }
        winitWindow.makeKeyAndVisible()
        self.window = winitWindow
        NSLog(
            "RERA21 SceneDelegate: attached WinitUIWindow \(Int(bounds.width))x\(Int(bounds.height))@\(Int(windowScene.screen.scale))x"
        )
    }
}

@_cdecl("rera21_ios_attach_view")
public func rera21_ios_attach_view(_ uiViewPtr: UnsafeMutableRawPointer?) {
    guard let uiViewPtr else { return }
    let view = Unmanaged<UIView>.fromOpaque(uiViewPtr).takeUnretainedValue()
    if let delegate = SceneDelegate.shared {
        delegate.attach(view: view)
    } else if let winitWindow = view.window {
        SceneDelegate.pendingWindow = winitWindow
        NSLog("RERA21 SceneDelegate: queued WinitUIWindow until scene connects")
    } else {
        NSLog("RERA21 SceneDelegate: shared delegate and UIWindow not ready during attach")
    }
}
