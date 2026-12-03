import Foundation
import SpookyFFI

public enum SpookyCoreError: Error, LocalizedError, Sendable {
    case engineError(String)
    case invalidUTF8Response
    case encodingError(String)

    public var errorDescription: String? {
        switch self {
        case .engineError(let message): return message
        case .invalidUTF8Response: return "spooky-ffi returned non-UTF-8 bytes"
        case .encodingError(let message): return message
        }
    }
}

public struct SpookyPreservedCard: Codable, Sendable, Equatable {
    public let id: String
    public let cardType: String
    public let rawJson: String

    public init(id: String, cardType: String, rawJson: String) {
        self.id = id
        self.cardType = cardType
        self.rawJson = rawJson
    }
}

public struct SpookyMarkdownProjection: Codable, Sendable, Equatable {
    public let markdown: String
    public let preservedCards: [SpookyPreservedCard]
}

public struct SpookyRenderHtmlResult: Codable, Sendable, Equatable {
    public let html: String
    public let errors: [String]
}

public struct SpookyPostBundleInput: Codable, Sendable, Equatable {
    public let lexical: String?
    public let markdown: String?
    public let html: String?
    public let siteUrl: String
    public let additionalImages: UInt32
    public let sandbox: Bool

    public init(
        lexical: String? = nil,
        markdown: String? = nil,
        html: String? = nil,
        siteUrl: String,
        additionalImages: UInt32 = 0,
        sandbox: Bool = false
    ) {
        self.lexical = lexical
        self.markdown = markdown
        self.html = html
        self.siteUrl = siteUrl
        self.additionalImages = additionalImages
        self.sandbox = sandbox
    }
}

public struct SpookyRenderedPostBundle: Codable, Sendable, Equatable {
    public let lexical: String
    public let html: String
    public let plaintext: String
    public let readingTime: UInt32
    public let mediaUrls: [String]
    public let errors: [String]
}

public enum SpookyMergeStatus: String, Codable, Sendable, Equatable {
    case merged
    case conflict
}

public struct SpookyMergeConflict: Codable, Sendable, Equatable {
    public let index: Int
    public let baseJson: String
    public let localJson: String
    public let remoteJson: String
}

public struct SpookyMergeResult: Codable, Sendable, Equatable {
    public let status: SpookyMergeStatus
    public let lexical: String
    public let conflicts: [SpookyMergeConflict]
}

/// Thread-safe, zero-I/O Swift 6 facade over `spooky-core` via `SpookyFFI`.
public enum SpookyCore {
    public static func version() throws -> String {
        try consumeResult(spooky_core_version())
    }

    public static func parseLexicalDocument(_ lexicalJson: String) throws -> String {
        try withUTF8(lexicalJson) { ptr, len in
            try consumeResult(spooky_parse_lexical(ptr, len))
        }
    }

    public static func serializeLexicalDocument(_ documentJson: String) throws -> String {
        try withUTF8(documentJson) { ptr, len in
            try consumeResult(spooky_serialize_lexical(ptr, len))
        }
    }

    public static func lexicalToMarkdown(_ lexicalJson: String) throws -> SpookyMarkdownProjection {
        let json = try withUTF8(lexicalJson) { ptr, len in
            try consumeResult(spooky_lexical_to_markdown(ptr, len))
        }
        return try decodeJSON(SpookyMarkdownProjection.self, from: json)
    }

    public static func markdownToLexical(
        _ markdown: String,
        preservedCards: [SpookyPreservedCard] = []
    ) throws -> String {
        let cardsJson = try encodeJSON(preservedCards)
        return try withUTF8(markdown) { mdPtr, mdLen in
            try withUTF8(cardsJson) { cardsPtr, cardsLen in
                try consumeResult(spooky_markdown_to_lexical(mdPtr, mdLen, cardsPtr, cardsLen))
            }
        }
    }

    public static func renderPostBundle(_ input: SpookyPostBundleInput) throws -> SpookyRenderedPostBundle {
        let inputJson = try encodeJSON(input)
        let outJson = try withUTF8(inputJson) { ptr, len in
            try consumeResult(spooky_render_post_bundle(ptr, len))
        }
        return try decodeJSON(SpookyRenderedPostBundle.self, from: outJson)
    }

    public static func renderLexicalHtml(
        _ lexicalJson: String,
        siteUrl: String
    ) throws -> SpookyRenderHtmlResult {
        let outJson = try withUTF8(lexicalJson) { lexPtr, lexLen in
            try withUTF8(siteUrl) { urlPtr, urlLen in
                try consumeResult(spooky_render_lexical_html(lexPtr, lexLen, urlPtr, urlLen))
            }
        }
        return try decodeJSON(SpookyRenderHtmlResult.self, from: outJson)
    }

    public static func extractMediaUrls(_ lexicalJson: String) throws -> [String] {
        let outJson = try withUTF8(lexicalJson) { ptr, len in
            try consumeResult(spooky_extract_media_urls(ptr, len))
        }
        return try decodeJSON([String].self, from: outJson)
    }

    public static func rewriteDocumentUrls(
        _ lexicalJson: String,
        fromPrefix: String,
        toPrefix: String
    ) throws -> String {
        try withUTF8(lexicalJson) { docPtr, docLen in
            try withUTF8(fromPrefix) { fromPtr, fromLen in
                try withUTF8(toPrefix) { toPtr, toLen in
                    try consumeResult(
                        spooky_rewrite_document_urls(docPtr, docLen, fromPtr, fromLen, toPtr, toLen)
                    )
                }
            }
        }
    }

    public static func mergeLexicalDocuments(
        base: String,
        local: String,
        remote: String
    ) throws -> SpookyMergeResult {
        let outJson = try withUTF8(base) { bPtr, bLen in
            try withUTF8(local) { lPtr, lLen in
                try withUTF8(remote) { rPtr, rLen in
                    try consumeResult(
                        spooky_merge_lexical_documents(bPtr, bLen, lPtr, lLen, rPtr, rLen)
                    )
                }
            }
        }
        return try decodeJSON(SpookyMergeResult.self, from: outJson)
    }

    public static func readingMinutes(html: String, additionalImages: UInt32 = 0) -> UInt32 {
        var bytes = Array(html.utf8)
        return bytes.withUnsafeBufferPointer { buf in
            spooky_reading_minutes(buf.baseAddress, buf.count, additionalImages)
        }
    }

    // MARK: - Internal C-ABI Helpers

    private static func withUTF8<T>(
        _ string: String,
        _ body: (UnsafePointer<UInt8>?, Int) throws -> T
    ) throws -> T {
        let bytes = Array(string.utf8)
        return try bytes.withUnsafeBufferPointer { buf in
            try body(buf.baseAddress, buf.count)
        }
    }

    private static func consumeResult(_ result: SpookyResult) throws -> String {
        defer { spooky_result_free(result) }
        if result.ok {
            if result.data_len == 0 || result.data_ptr == nil {
                return ""
            }
            let buf = UnsafeBufferPointer(start: result.data_ptr, count: result.data_len)
            guard let text = String(bytes: buf, encoding: .utf8) else {
                throw SpookyCoreError.invalidUTF8Response
            }
            return text
        } else {
            let message: String
            if result.err_len > 0, let errPtr = result.err_ptr {
                let buf = UnsafeBufferPointer(start: errPtr, count: result.err_len)
                message = String(bytes: buf, encoding: .utf8) ?? "unknown spooky-ffi error"
            } else {
                message = "unknown spooky-ffi error"
            }
            throw SpookyCoreError.engineError(message)
        }
    }

    private static func encodeJSON<T: Encodable>(_ value: T) throws -> String {
        let data = try JSONEncoder().encode(value)
        guard let str = String(data: data, encoding: .utf8) else {
            throw SpookyCoreError.encodingError("failed to encode UTF-8 JSON")
        }
        return str
    }

    private static func decodeJSON<T: Decodable>(_ type: T.Type, from json: String) throws -> T {
        guard let data = json.data(using: .utf8) else {
            throw SpookyCoreError.invalidUTF8Response
        }
        return try JSONDecoder().decode(type, from: data)
    }
}
