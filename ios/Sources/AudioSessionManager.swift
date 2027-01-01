import AVFAudio
import Foundation
import UIKit

final class AudioSessionManager {
    static let shared = AudioSessionManager()

    private var observers: [NSObjectProtocol] = []
    private var configured = false

    private init() {}

    func configure() {
        applySession()
        guard !configured else { return }
        configured = true

        let center = NotificationCenter.default
        observers.append(
            center.addObserver(
                forName: AVAudioSession.interruptionNotification,
                object: nil,
                queue: .main
            ) { [weak self] notification in
                self?.handleInterruption(notification)
            }
        )
        observers.append(
            center.addObserver(
                forName: AVAudioSession.routeChangeNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.reactivate()
            }
        )
        observers.append(
            center.addObserver(
                forName: AVAudioSession.mediaServicesWereResetNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.applySession()
            }
        )
        observers.append(
            center.addObserver(
                forName: UIApplication.didBecomeActiveNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.reactivate()
            }
        )
    }

    private func applySession() {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [])
            try session.setActive(true)
            NSLog("RERA21 AudioSession active (playback)")
        } catch {
            NSLog("RERA21 AudioSession configure failed: \(error.localizedDescription)")
        }
    }

    private func reactivate() {
        do {
            try AVAudioSession.sharedInstance().setActive(true)
        } catch {
            NSLog("RERA21 AudioSession reactivate failed: \(error.localizedDescription)")
        }
    }

    private func handleInterruption(_ notification: Notification) {
        guard
            let userInfo = notification.userInfo,
            let rawType = userInfo[AVAudioSessionInterruptionTypeKey] as? UInt,
            let type = AVAudioSession.InterruptionType(rawValue: rawType)
        else {
            return
        }
        switch type {
        case .began:
            NSLog("RERA21 AudioSession interruption began")
        case .ended:
            let optionsRaw = userInfo[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
            let options = AVAudioSession.InterruptionOptions(rawValue: optionsRaw)
            NSLog("RERA21 AudioSession interruption ended (shouldResume=\(options.contains(.shouldResume)))")
            reactivate()
        @unknown default:
            break
        }
    }
}
