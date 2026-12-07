import Foundation

/// Why a subscription ended early. A normal end (the connection closed) is `nil` from the iterator instead.
package enum RouterError: Error, Equatable, Sendable {
    /// The subscriber fell `bufferLimit` notifications behind. Items already queued are still delivered first;
    /// the subscriber must treat this as "something may be lost" (C10 §6.3: end the wait).
    case overflow
}

/// Params of one notification, raw. Decoding is the subscriber's job.
package typealias NotificationSubscription = AsyncThrowingStream<Data?, any Error>

/// The one consumer of `JSONRPCConnection.notifications` (S6b-0). That stream allows a single reader, while the
/// conversation (S6b), the ChatGPT sign-in (C10) and tool progress (W1) all need notifications, so this fans them
/// out by method. Only known `IncomingNotification` cases reach it; unknown methods stay counted in Transport.
/// Params are never logged or kept beyond the subscriber's buffer.
package actor NotificationRouter {
    /// [estimate] Per-subscription queue. S2b measures it; it moves to `Limits` when Transport may change.
    package static let maxQueuedNotificationsPerSubscription = 256

    /// Notifications that arrived with no subscriber for their method: dropped, counted only.
    package private(set) var unrouted: [IncomingNotification: Int] = [:]
    /// Subscriptions cut off with `RouterError.overflow`, per method.
    package private(set) var overflowed: [IncomingNotification: Int] = [:]

    private let bufferLimit: Int
    private var subscribers: [IncomingNotification: [Int: NotificationSubscription.Continuation]] = [:]
    private var nextID = 0
    private var sourceEnded = false
    private var pump: Task<Void, Never>?

    /// `async` so the initializer is actor-isolated and may start the pump (a sync actor init may not store it).
    package init(_ source: AsyncStream<(IncomingNotification, Data?)>,
                 bufferLimit: Int = NotificationRouter.maxQueuedNotificationsPerSubscription) async {
        self.bufferLimit = max(1, bufferLimit)
        pump = Task { [weak self] in
            for await (method, params) in source {
                guard let self else { return }
                await self.route(method, params)
            }
            await self?.endAll()
        }
    }

    deinit {
        pump?.cancel()
        for continuation in subscribers.values.flatMap(\.values) { continuation.finish() }
    }

    /// Subscribe before sending a request: notifications arriving without subscribers are discarded.
    /// A new subscription for one method. Several subscribers of the same method each get every notification.
    /// Ending the iteration (or cancelling its task) unsubscribes. After the source ended it finishes at once.
    package func subscribe(_ method: IncomingNotification) -> NotificationSubscription {
        let (stream, continuation) = NotificationSubscription.makeStream(bufferingPolicy: .bufferingOldest(bufferLimit))
        guard !sourceEnded else { continuation.finish(); return stream }
        let id = nextID
        nextID += 1
        subscribers[method, default: [:]][id] = continuation
        continuation.onTermination = { @Sendable [weak self] _ in
            Task { await self?.remove(method, id) }
        }
        return stream
    }

    /// Live subscribers of one method (tests and diagnostics).
    package func subscriberCount(_ method: IncomingNotification) -> Int { subscribers[method]?.count ?? 0 }

    /// Returns once the source has ended and every subscription was finished.
    package func waitUntilSourceEnds() async { await pump?.value }

    private func route(_ method: IncomingNotification, _ params: Data?) {
        guard let targets = subscribers[method], !targets.isEmpty else {
            unrouted[method, default: 0] += 1
            return
        }
        for (id, continuation) in targets {
            switch continuation.yield(params) {
            case .enqueued: break
            case .dropped:
                // Never drop silently: cut this subscriber off; the others are not held up.
                subscribers[method]?[id] = nil
                overflowed[method, default: 0] += 1
                continuation.finish(throwing: RouterError.overflow)
            case .terminated: subscribers[method]?[id] = nil
            @unknown default: subscribers[method]?[id] = nil
            }
        }
    }

    private func remove(_ method: IncomingNotification, _ id: Int) { subscribers[method]?[id] = nil }

    private func endAll() {
        sourceEnded = true
        let all = subscribers.values.flatMap(\.values)
        subscribers = [:]
        for continuation in all { continuation.finish() }
    }
}
