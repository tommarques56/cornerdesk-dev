import CLlama
import CornerKit
import Foundation

/// Where the chat model is: the same folders as the embedding model (`LlamaModels.folders`), looked for by the file
/// `ModelFiles.ChatModel` names. `nil` until it's downloaded (`cornerdesk download-model --chat`).
public enum LlamaChatModels {
    public static var file: ModelFiles.File { ModelFiles.ChatModel.file }

    public static func locate() -> URL? {
        for folder in LlamaModels.folders {
            let url = folder.appendingPathComponent(file.name)
            if FileManager.default.fileExists(atPath: url.path) { return url }
        }
        return nil
    }
}

/// Qwen3 on llama.cpp, in this process: answers a question over excerpts of the indexed files. The model stays loaded
/// between questions (reloading 2.5 GB costs seconds); one generation runs at a time (`ask` serializes on `run`), and
/// `isCancelled` is asked before every token, so a new question or Escape ends the one in flight at its next word.
///
/// Greedy sampling, the model's own chat template, a context of 8192 tokens: enough for a question and a handful of
/// excerpts. GPU when llama.cpp has one (Metal on a Mac; CUDA or Vulkan elsewhere, as the embeddings run on), the
/// processor otherwise (`LlamaEmbedder.cpuOnly`, `CORNERDESK_DEVICE=cpu`).
public final class LlamaChat: @unchecked Sendable {   // one generation at a time, guarded by `run`
    private let model: OpaquePointer
    private let context: OpaquePointer
    private let vocab: OpaquePointer
    private let run = NSLock()

    /// Loads the chat model. Throws `WorkerError.notFound` when it isn't downloaded yet.
    public static func load(log: URL? = nil) throws -> LlamaChat {
        LlamaLog.shared.send(to: log)
        _ = LlamaEmbedder.hasGPU   // llama.cpp's process-wide setup, once (backends loaded, log routed)
        guard let url = LlamaChatModels.locate() else {
            throw WorkerError.notFound("the chat model isn't downloaded yet (\(ModelFiles.ChatModel.file.name))")
        }
        var modelParams = llama_model_default_params()
        modelParams.n_gpu_layers = LlamaEmbedder.cpuOnly ? 0 : 999
        guard let model = llama_model_load_from_file(url.path, modelParams) else {
            throw WorkerError.failed("can't load \(url.path)")
        }
        var params = llama_context_default_params()
        params.n_ctx = 8192
        params.n_batch = 2048
        params.n_ubatch = 512
        #if !os(macOS)
        params.n_threads = LlamaEmbedder.threads
        params.n_threads_batch = LlamaEmbedder.threads
        #endif
        guard let context = llama_init_from_model(model, params) else {
            llama_model_free(model)
            throw WorkerError.failed("can't create a llama.cpp context for the chat model")
        }
        return LlamaChat(model: model, context: context)
    }

    private init(model: OpaquePointer, context: OpaquePointer) {
        self.model = model
        self.context = context
        vocab = llama_model_get_vocab(model)
    }

    deinit {
        llama_free(context)
        llama_model_free(model)
    }

    /// One question: the messages through the model's chat template, then tokens until it ends, `maxTokens` at most.
    /// Each piece goes to `onToken` as it's made; `isCancelled()` is asked before every one. Returns the whole answer.
    public func ask(messages: [(role: String, content: String)], maxTokens: Int = 900,
                    onToken: (String) -> Void, isCancelled: () -> Bool) throws -> String {
        run.lock()
        defer { run.unlock() }
        // A question starts from a clean cache: the last one's tokens must not steer this one.
        llama_memory_clear(llama_get_memory(context), true)

        let prompt = try template(messages)
        var tokens = try tokenize(prompt)
        // With CORNERDESK_LOG_PROMPT set, the prompt's head and tail go to a file beside the answer:
        // what the model was actually shown, when an answer comes back sideways.
        if ProcessInfo.processInfo.environment["CORNERDESK_LOG_PROMPT"] == "1" {
            let dump = "\n=== prompt: \(prompt.count) chars, \(tokens.count) tokens ===\nHEAD: \(prompt.prefix(400))\nTAIL: \(prompt.suffix(400))\n"
            let path = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("cornerdesk-prompt.log")
            if let data = dump.data(using: .utf8) {
                if let handle = try? FileHandle(forWritingTo: path) {
                    handle.seekToEndOfFile(); handle.write(data); try? handle.close()
                } else {
                    try? data.write(to: path)
                }
            }
        }
        guard !tokens.isEmpty else { throw WorkerError.failed("the question tokenized to nothing") }
        // Leave room for the answer inside the context.
        let room = max(64, Int(llama_n_ctx(context)) - tokens.count - 8)
        let budget = min(maxTokens, room)
        try decode(Array(tokens))

        var chain = llama_sampler_chain_init(llama_sampler_chain_default_params())
        defer { llama_sampler_free(chain) }
        llama_sampler_chain_add(chain, llama_sampler_init_greedy())

        var answer = ""
        var made = 0
        // Pieces that could still turn out to be a <|special token> are held back, never shown until sure: some
        // answers spell <|im_end|> out as ordinary words before the real one ends the generation.
        var hold = ""
        while made < budget {
            if isCancelled() { return answer }
            let token = llama_sampler_sample(chain, context, -1)
            llama_sampler_accept(chain, token)
            if llama_vocab_is_eog(vocab, token) { break }
            let piece = piece(of: token)
            if !piece.isEmpty {
                let drained = Self.drain(hold + piece)
                hold = drained.hold
                if !drained.show.isEmpty {
                    answer += drained.show
                    onToken(drained.show)
                }
            }
            var next = token
            let batch = withUnsafeMutablePointer(to: &next) { llama_batch_get_one($0, 1) }
            guard llama_decode(context, batch) == 0 else { throw WorkerError.failed("llama_decode failed mid-answer") }
            made += 1
        }
        // A last pass over the whole answer: whatever <|…|> slipped through the piece-by-piece
        // removal never reaches the person.
        return Self.drain(answer).show
    }

    /// `text` with every <|…|> special-token passage removed: what can be shown now, and the tail to hold back
    /// (a "<|" whose "|>" hasn't arrived yet — it could still grow into a special token).
    private static func drain(_ text: String) -> (show: String, hold: String) {
        var rest = text
        var hold = ""
        while let open = rest.range(of: "<|") {
            if let close = rest.range(of: "|>", range: open.upperBound..<rest.endIndex) {
                rest.removeSubrange(open.lowerBound..<close.upperBound)
            } else {
                hold = String(rest[open.lowerBound...])
                rest.removeSubrange(open.lowerBound...)
                break
            }
        }
        return (rest, hold)
    }

    /// The messages through the model's chat template, ready to tokenize.
    ///
    /// The chat structs hold bare pointers into the strings, and the strings must live until the
    /// template is applied: pointers to strings freed too early once left the model an empty user
    /// turn — it answered a question it never saw ("I'm ready to assist you"), and only some runs,
    /// because freed memory is read at random. Every role and content now sits in one buffer,
    /// built inside the very scope that applies the template, so the pointers can't outlive it.
    private func template(_ messages: [(role: String, content: String)]) throws -> String {
        guard let template = llama_model_chat_template(model, nil) else {
            throw WorkerError.failed("the chat model carries no chat template")
        }
        let bytes = messages.reduce(0) { $0 + $1.role.utf8.count + $1.content.utf8.count + 2 }
        var buffer = [CChar](repeating: 0, count: Swift.max(bytes, 16))
        return try buffer.withUnsafeMutableBufferPointer { buf in
            var chat: [llama_chat_message] = []
            var offset = 0
            func place(_ text: String) -> UnsafeMutablePointer<CChar> {
                let ptr = buf.baseAddress!.advanced(by: offset)
                for (index, byte) in text.utf8.enumerated() {
                    ptr[index] = CChar(bitPattern: byte)
                }
                ptr[text.utf8.count] = 0
                offset += text.utf8.count + 1
                return ptr
            }
            for message in messages {
                chat.append(llama_chat_message(role: place(message.role), content: place(message.content)))
            }
            let characters = messages.reduce(0) { $0 + $1.content.count } + 4096
            var output = [CChar](repeating: 0, count: characters * 2)
            var used = output.withUnsafeMutableBufferPointer { place in
                chat.withUnsafeBufferPointer { messages in
                    llama_chat_apply_template(template, messages.baseAddress, chat.count, true,
                                              place.baseAddress, Int32(place.count))
                }
            }
            if used < 0 {   // the estimate was short: one bigger try
                output = [CChar](repeating: 0, count: -Int(used) + 64)
                used = output.withUnsafeMutableBufferPointer { place in
                    chat.withUnsafeBufferPointer { messages in
                        llama_chat_apply_template(template, messages.baseAddress, chat.count, true,
                                                  place.baseAddress, Int32(place.count))
                    }
                }
            }
            guard used >= 0 else { throw WorkerError.failed("can't apply the chat template") }
            return output.withUnsafeBytes { String(decoding: $0.prefix(Int(used)), as: UTF8.self) }
        }
    }

    private func tokenize(_ text: String) throws -> [llama_token] {
        var capacity = text.utf8.count + 16
        var tokens = [llama_token](repeating: 0, count: capacity)
        var used = text.withCString { cstring in
            llama_tokenize(vocab, cstring, Int32(text.utf8.count), &tokens, Int32(capacity), true, false)
        }
        if used < 0 {   // the estimate was short
            capacity = -Int(used) + 16
            tokens = [llama_token](repeating: 0, count: capacity)
            used = text.withCString { cstring in
                llama_tokenize(vocab, cstring, Int32(text.utf8.count), &tokens, Int32(capacity), true, false)
            }
        }
        guard used >= 0 else { throw WorkerError.failed("can't tokenize the question") }
        return Array(tokens.prefix(Int(used)))
    }

    /// The whole prompt in batches the context takes at once.
    private func decode(_ tokens: [llama_token]) throws {
        var start = 0
        while start < tokens.count {
            var chunk = Array(tokens[start..<Swift.min(start + 2048, tokens.count)])
            let count = Int32(chunk.count)
            let batch = chunk.withUnsafeMutableBufferPointer { llama_batch_get_one($0.baseAddress, count) }
            guard llama_decode(context, batch) == 0 else { throw WorkerError.failed("llama_decode failed") }
            start += chunk.count
        }
    }

    /// One token as its text (UTF-8, special tokens left out).
    private func piece(of token: llama_token) -> String {
        var buffer = [CChar](repeating: 0, count: 256)
        let used = buffer.withUnsafeMutableBufferPointer { place in
            llama_token_to_piece(vocab, token, place.baseAddress, Int32(place.count), 0, false)
        }
        guard used > 0 else { return "" }
        if Int(used) > buffer.count {   // rare: a piece longer than the buffer
            var big = [CChar](repeating: 0, count: Int(used) + 1)
            let again = big.withUnsafeMutableBufferPointer { place in
                llama_token_to_piece(vocab, token, place.baseAddress, Int32(place.count), 0, false)
            }
            guard again > 0 else { return "" }
            return big.withUnsafeBytes { String(decoding: $0.prefix(Int(again)), as: UTF8.self) }
        }
        return buffer.withUnsafeBytes { String(decoding: $0.prefix(Int(used)), as: UTF8.self) }
    }
}