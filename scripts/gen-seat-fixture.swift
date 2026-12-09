import Foundation

// The exact shape ClaudeSeatPayload encodes to, written by the real
// PropertyListEncoder. Golden bytes for the Rust decode parity test.
struct ClaudeSeatPayload: Codable {
    let email: String
    var accessToken: String
    var expiresAt: Date
    let subscriptionType: String
    let rateLimitTier: String?
    let generation: Int
    let observationTicket: Int
    var refreshToken: String? = nil
    var scopes: [String]? = nil
}

let payload = ClaudeSeatPayload(
    email: "seat@example.com",
    accessToken: "old-token",
    expiresAt: Date(timeIntervalSince1970: 1_785_000_000 + 28_800),
    subscriptionType: "pro",
    rateLimitTier: nil,
    generation: 3,
    observationTicket: 7,
    refreshToken: "rt-old",
    scopes: ["user:profile"]
)
let encoder = PropertyListEncoder()
encoder.outputFormat = .binary
let data = try encoder.encode(payload)
try data.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
print("wrote \(data.count) bytes")
