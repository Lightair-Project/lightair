import CoreMedia
import CoreMediaIO
import CoreVideo
import Foundation

/// Moves pictures from Lightair's input stream to the output stream apps read.
///
/// Everything here runs on one serial queue; the public methods may be called from any thread
/// and only hand their work to that queue.
///
/// - While any app reads the output, one timer at the chosen frame rate keeps it fed: Lightair's
///   newest picture when there is one, the last one again when Lightair hitches, the placeholder
///   once Lightair has been silent for a while or has stopped.
/// - While Lightair's input runs, a second timer pulls from it at about twice the frame rate,
///   and each new picture goes out as soon as it arrives (no later than the rate allows).
/// - With no reader and no input, no timer runs.
final class LightairFrameRouter {
    /// Silence from Lightair after which the placeholder takes over.
    private static let liveTimeout: UInt64 = 1_500_000_000
    /// Pull interval while apps read: twice Lightair's 60 frames a second.
    private static let readingPullInterval: UInt64 = 1_000_000_000 / 120
    /// Pull interval while nobody reads: just enough to keep Lightair's queue from going stale.
    private static let idlePullInterval: UInt64 = 1_000_000_000 / 15
    /// How long a reader may be missing from the stream's client list before it counts as gone.
    private static let vanishGrace: DispatchTimeInterval = .milliseconds(500)

    private let queue = DispatchQueue(label: "app.lightair.virtual-camera.frames", qos: .userInteractive)
    private let settings: LightairCameraSettings

    private var device: CMIOExtensionDevice?
    private var output: CMIOExtensionStream?
    private var input: CMIOExtensionStream?
    private var observations: [NSKeyValueObservation] = []

    /// The format and rate the output currently runs at.
    private var active: LightairCameraSettings.Snapshot

    // Apps reading the output.
    private var readerStarts = 0
    /// Whether the output's client list has shown anyone since the output started (only then is
    /// an empty list trusted to mean every reader has gone).
    private var sawReaders = false
    private var outputTimer: DispatchSourceTimer?
    private var converter: LightairFrameConverter?
    private var placeholderSource: CVPixelBuffer?
    private var placeholderFrame: CVPixelBuffer?
    private var lastSent: UInt64 = 0
    private var lastFreshSent: UInt64 = 0
    private var lastStamp: UInt64 = 0
    /// Whether the last picture sent was a repeat or the placeholder rather than a new one.
    private var lastWasRepeat = true

    // Lightair writing into the input.
    private var writerClient: CMIOExtensionClient?
    private var writerStarts = 0
    /// Bumped whenever the input stops, so pulls still in flight are ignored.
    private var writerSession: UInt64 = 0
    private var pullTimer: DispatchSourceTimer?
    private var pullInterval: UInt64 = 0
    private var pulling = false

    // Lightair's newest picture.
    private var latestInput: CVPixelBuffer?
    /// `latestInput` in the active format (nil until converted).
    private var latestFrame: CVPixelBuffer?
    private var latestArrival: UInt64 = 0
    /// Whether `latestInput` hasn't gone out yet.
    private var latestPending = false

    init(settings: LightairCameraSettings) {
        self.settings = settings
        active = settings.snapshot
    }

    // MARK: - Calls from the camera's sources (any thread)

    func attach(device: CMIOExtensionDevice, output: CMIOExtensionStream, input: CMIOExtensionStream) {
        queue.sync {
            self.device = device
            self.output = output
            self.input = input
        }
        observations = [
            output.observe(\.streamingClients, options: []) { [weak self] _, _ in
                self?.queue.async { self?.readerListChanged() }
            },
        ]
    }

    func authoriseReader(_ client: CMIOExtensionClient) {
        LightairCameraSpec.log.info("pid \(client.pid) may read the camera")
    }

    func readerStarted() {
        queue.async { [self] in
            readerStarts += 1
            if readerStarts == 1 {
                startOutput()
            }
            publishReaders()
        }
    }

    func readerStopped() {
        queue.async { [self] in
            guard readerStarts > 0 else {
                LightairCameraSpec.log.notice("the output was stopped more often than started; ignored")
                return
            }
            readerStarts -= 1
            if readerStarts == 0 {
                stopOutput()
            }
            publishReaders()
        }
    }

    func authoriseWriter(_ client: CMIOExtensionClient) {
        queue.async { [self] in
            writerClient = client
            LightairCameraSpec.log.info("pid \(client.pid) writes into the camera")
        }
    }

    func writerStarted() {
        queue.async { [self] in
            writerStarts += 1
            if writerStarts == 1 {
                writerSession &+= 1
                schedulePulling()
            }
        }
    }

    func writerStopped() {
        queue.async { [self] in
            guard writerStarts > 0 else {
                LightairCameraSpec.log.notice("the input was stopped more often than started; ignored")
                return
            }
            writerStarts -= 1
            if writerStarts == 0 {
                endInput()
            }
        }
    }

    func clientDisconnected(_ client: CMIOExtensionClient) {
        let id = client.clientID
        queue.async { [self] in
            if writerClient?.clientID == id {
                writerClient = nil
                if writerStarts > 0 {
                    LightairCameraSpec.log.notice("Lightair went away without stopping its input")
                    writerStarts = 0
                    endInput()
                }
            }
        }
        queue.asyncAfter(deadline: .now() + Self.vanishGrace) { [weak self] in
            self?.dropVanishedReaders()
        }
    }

    /// The output's format or rate was changed by an app (see LightairCameraSettings).
    func settingsChanged() {
        queue.async { [self] in
            let chosen = settings.snapshot
            let formatChanged = chosen.formatIndex != active.formatIndex
            let rateChanged = CMTimeCompare(chosen.frameDuration, active.frameDuration) != 0
            guard formatChanged || rateChanged else { return }
            active.formatIndex = chosen.formatIndex
            active.frameDuration = chosen.frameDuration
            LightairCameraSpec.log.info("output is now \(self.active.formatText, privacy: .public)")

            if formatChanged {
                converter = nil
                placeholderFrame = nil
                latestFrame = nil
                if readerStarts > 0 {
                    prepareOutput()
                }
            }
            if rateChanged, readerStarts > 0 {
                scheduleOutput()
            }

            var streamChanges: [CMIOExtensionProperty: CMIOExtensionPropertyState<AnyObject>] = [
                .streamActiveFormatIndex: CMIOExtensionPropertyState(value: NSNumber(value: active.formatIndex)),
            ]
            if let duration = CMTimeCopyAsDictionary(active.frameDuration, allocator: kCFAllocatorDefault) {
                streamChanges[.streamFrameDuration] = CMIOExtensionPropertyState(value: duration as NSDictionary)
            }
            output?.notifyPropertiesChanged(streamChanges)
            device?.notifyPropertiesChanged([
                LightairCameraSpec.formatProperty: lightairReadOnlyState(active.formatText as NSString),
            ])
        }
    }

    // MARK: - Readers (on the queue)

    private func readerListChanged() {
        guard let output else { return }
        if !output.streamingClients.isEmpty {
            sawReaders = readerStarts > 0
        } else if readerStarts > 0 {
            queue.asyncAfter(deadline: .now() + Self.vanishGrace) { [weak self] in
                self?.dropVanishedReaders()
            }
        }
        publishReaders()
    }

    /// Stops the output when every reader has gone without stopping it.
    private func dropVanishedReaders() {
        guard readerStarts > 0, sawReaders, let output, output.streamingClients.isEmpty else { return }
        LightairCameraSpec.log.notice("every app reading the camera went away without stopping it")
        readerStarts = 0
        stopOutput()
        publishReaders()
    }

    /// Tells Lightair how many apps are reading (0 exactly when the output isn't running).
    private func publishReaders() {
        let count = readerStarts == 0 ? 0 : max(1, output?.streamingClients.count ?? 0)
        let (_, changed) = settings.update { $0.readers = count }
        guard changed else { return }
        device?.notifyPropertiesChanged([
            LightairCameraSpec.readersProperty: lightairReadOnlyState(String(count) as NSString),
        ])
    }

    private func startOutput() {
        LightairCameraSpec.log.info("output started")
        sawReaders = !(output?.streamingClients.isEmpty ?? true)
        lastSent = 0
        lastFreshSent = 0
        lastWasRepeat = true
        latestFrame = nil
        prepareOutput()
        scheduleOutput()
        schedulePulling()
    }

    private func stopOutput() {
        LightairCameraSpec.log.info("output stopped")
        outputTimer?.cancel()
        outputTimer = nil
        sawReaders = false
        // Nobody to convert for: release the output pool and its buffers.
        converter = nil
        placeholderFrame = nil
        latestFrame = nil
        schedulePulling()
    }

    /// Makes the converter and the placeholder for the active format.
    private func prepareOutput() {
        if converter == nil {
            converter = LightairFrameConverter(format: active.format)
        }
        if placeholderSource == nil {
            placeholderSource = LightairPlaceholder.render()
        }
        if placeholderFrame == nil, let converter, let placeholderSource {
            placeholderFrame = converter.conform(placeholderSource)
        }
    }

    private func scheduleOutput() {
        outputTimer?.cancel()
        outputTimer = makeTimer(interval: frameNanoseconds, leeway: .microseconds(500)) { [weak self] in
            self?.tick()
        }
    }

    /// One output beat at the active frame rate.
    private func tick() {
        let now = lightairHostTimeNanoseconds()
        let frame = frameNanoseconds

        if writerStarts > 0, let latestInput, now - latestArrival < Self.liveTimeout {
            // A picture that came in sooner than the chosen rate allows is due now.
            let newDue = latestPending && now - lastFreshSent >= frame * 3 / 4
            // Lightair is late: its last picture goes out again, every beat, so apps never stall.
            let repeatDue = lastWasRepeat || now - lastSent >= frame * 5 / 4
            guard newDue || repeatDue else { return }
            if latestFrame == nil {
                latestFrame = converter?.conform(latestInput)
            }
            if let latestFrame {
                send(latestFrame, at: now, fresh: latestPending)
            }
            return
        }

        if placeholderFrame == nil {
            prepareOutput()
        }
        if let placeholderFrame {
            send(placeholderFrame, at: now, fresh: false)
        }
    }

    private func send(_ image: CVPixelBuffer, at now: UInt64, fresh: Bool) {
        guard let output, let converter else { return }
        // Host time only moves forward, but two sends in one nanosecond must still differ.
        let stamp = max(now, lastStamp + 1)
        guard let sample = converter.makeSample(image, hostTime: stamp, duration: active.frameDuration) else {
            return
        }
        output.send(sample, discontinuity: [], hostTimeInNanoseconds: stamp)
        lastStamp = stamp
        lastSent = now
        lastWasRepeat = !fresh
        if fresh {
            lastFreshSent = now
            latestPending = false
        }
    }

    // MARK: - Lightair's input (on the queue)

    private func schedulePulling() {
        guard writerStarts > 0 else {
            pullTimer?.cancel()
            pullTimer = nil
            return
        }
        let interval = readerStarts > 0 ? Self.readingPullInterval : Self.idlePullInterval
        guard pullTimer == nil || interval != pullInterval else { return }
        pullTimer?.cancel()
        pullInterval = interval
        pullTimer = makeTimer(interval: interval, leeway: .milliseconds(2)) { [weak self] in
            self?.pull()
        }
    }

    private func endInput() {
        LightairCameraSpec.log.info("Lightair's input stopped")
        writerSession &+= 1
        pulling = false
        schedulePulling()
        // The placeholder shows from the next beat.
        latestInput = nil
        latestFrame = nil
        latestPending = false
    }

    private func pull() {
        guard writerStarts > 0, !pulling, let input else { return }
        guard let client = writerClient ?? input.streamingClients.first else { return }
        pulling = true
        let session = writerSession
        input.consumeSampleBuffer(from: client) { [weak self] sample, sequence, _, more, error in
            guard let self else { return }
            self.queue.async {
                self.consumed(sample, sequence: sequence, more: more, error: error, session: session)
            }
        }
    }

    private func consumed(_ sample: CMSampleBuffer?, sequence: UInt64, more: Bool, error: Error?, session: UInt64) {
        guard session == writerSession else { return }
        pulling = false
        guard let sample else {
            if let error {
                LightairCameraSpec.log.debug("nothing to take from Lightair: \(error.localizedDescription, privacy: .public)")
            }
            return
        }
        let now = lightairHostTimeNanoseconds()
        input?.notifyScheduledOutputChanged(
            CMIOExtensionScheduledOutput(sequenceNumber: sequence, hostTimeInNanoseconds: now)
        )
        guard let image = CMSampleBufferGetImageBuffer(sample) else {
            LightairCameraSpec.log.error("a sample from Lightair held no picture")
            if more { pull() }
            return
        }
        latestInput = image
        latestArrival = now
        latestFrame = nil
        latestPending = true
        if more {
            // Others are queued behind it: only the newest is worth showing.
            pull()
            return
        }
        // Out at once unless it comes sooner than the chosen rate allows; then it waits for the
        // next beat (and is converted only if it's still the newest by then).
        guard readerStarts > 0, let converter, now - lastFreshSent >= frameNanoseconds * 3 / 4 else { return }
        latestFrame = converter.conform(image)
        if let latestFrame {
            send(latestFrame, at: now, fresh: true)
        }
    }

    // MARK: - Helpers

    private var frameNanoseconds: UInt64 {
        let nanoseconds = active.frameDuration.lightairNanoseconds
        return nanoseconds > 0 ? nanoseconds : 1_000_000_000 / 60
    }

    private func makeTimer(
        interval: UInt64, leeway: DispatchTimeInterval, handler: @escaping () -> Void
    ) -> DispatchSourceTimer {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: .nanoseconds(Int(interval)), leeway: leeway)
        timer.setEventHandler(handler: handler)
        timer.activate()
        return timer
    }
}
