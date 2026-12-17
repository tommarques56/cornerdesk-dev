import CornerKit
import Foundation
import LlamaRuntime

/// `cornerdesk search-service`: the app's searcher as a process, for shells that can't link CornerKit (the Windows and Linux
/// shell). It keeps the index open and the query encoder warm, so a search while typing costs what it costs
/// in the Mac app (tens of milliseconds), not a process start.
///
/// Protocol: one JSON request per line on stdin, one JSON response per line on stdout, carrying the request's `id`.
///   {"op":"search","q":…,"code":bool,"kinds":[…],"limit":n,"meaning":bool,"prefix_last":bool}
///       → {"hits":[…], "strong":n, "meaning":bool, "ms":{"embed":…,"search":…}}
///         `meaning` false: keyword-only (while typing, or while the encoder isn't ready); `strong`: the weaker-matches
///         fold (`Searcher.strongCount`); each hit has the fields of `cornerdesk search --json` plus segment_id, modified,
///         size and info.
///   {"op":"embed_ahead","q":…,"code":bool}   → {"ok":true}: embeds and caches the text (the panel sends what's typed so
///                                               far on every keystroke, so the pause's vector is usually ready)
///   {"op":"text","segment":id,"code":bool}    → {"text":…}: the part of a file a hit points at, for the preview
///   {"op":"render","path":…,"kind":"pdf|video|image","loc":n,"pixels":n} → {"image":path}: a JPEG for a preview or a
///                                               thumbnail (a PDF's page `loc`, a video's frame at `loc` seconds, or a
///                                               picture a web view can't show, such as HEIC), made beside the requests
///                                               (typing never waits on one) and kept in <index>/previews until the
///                                               next start
///   {"op":"reload"}                           → {"ok":true,"vectors":n,"code_vectors":n}: after indexing changed the index
///   {"op":"summaries","code":bool}            → {"roots":[{"path","missing","unreadable","files","indexed","pending",
///                                               "failed","skipped","unfinished","kinds":{kind: n}}]}: what's indexed
///                                               under each chosen folder (each code folder, with `code`)
///   {"op":"folders","roots":[…],"skipped":[…],"types":[…],"code_roots":[…],"code_skipped":[…]} → {"ok":true}: each
///                                               optional; no code folders closes the code index
///   {"op":"prewarm"}                          → {"ok":true}: starts the encoder and loads the vectors (the panel opening)
///   {"op":"status"}                           → {"encoder":"stopped|starting|ready|unavailable","vectors":n,"files":n,
///                                               "searchable":n,"pending":n,"unfinished":n,…}
///   {"op":"quit"}                             → {"ok":true}, then exit
/// The encoder exits after `--encoder-idle` seconds without a query and the vectors are released (as in the app);
/// keyword search keeps working and the next query brings both back. After twice that time the process itself exits
/// (its memory back to the system; a shell starts it again on the next request).
final class SearchService: @unchecked Sendable {   // its state is guarded by `lock`
    private let directory: URL
    private var store: IndexStore
    private var searcher: Searcher
    private var codeStore: IndexStore?
    private var codeSearcher: Searcher?
    private var roots: [String], skipped: [String], types: Set<String>, codeRoots: [String], codeSkipped: [String]
    private let idleSeconds: Double
    private let log: URL

    private var encoder: (any Embedder)?
    private var encoderState = "stopped"
    private var vectorCache: [String: [Float]] = [:]
    private var lastQuery = Date()
    private var warnedAboutSource = false
    private let lock = NSLock()
    private let output = NSLock()
    /// Renders for previews: two at a time, beside the request loop, each made once per file version.
    private let previews: URL
    private var rendered: [String: String] = [:]
    private let renderLock = NSLock()
    private let renderSlots = DispatchSemaphore(value: 2)

    init(index: URL, roots: [String], skipped: [String], types: Set<String>, codeRoots: [String],
         codeSkipped: [String], idleSeconds: Double) throws {
        directory = index
        store = try IndexStore(directory: index, file: IndexStore.mainFile)
        searcher = try Searcher(store: store, loadVectors: false)
        self.roots = roots
        self.skipped = skipped
        self.types = types
        self.codeRoots = codeRoots
        self.codeSkipped = codeSkipped
        self.idleSeconds = idleSeconds
        log = index.appendingPathComponent("worker-query.log")
        previews = index.appendingPathComponent("previews")
        try? FileManager.default.removeItem(at: previews)
        try FileManager.default.createDirectory(at: previews, withIntermediateDirectories: true)
        try openCode()
    }

    /// The code index is open while there are code folders: without any, a shell can delete it (Windows won't delete an
    /// open file).
    private func openCode() throws {
        guard !codeRoots.isEmpty else { return }
        let store = try IndexStore(directory: directory, file: IndexStore.codeFile)
        codeStore = store
        codeSearcher = try Searcher(store: store, loadVectors: false)
    }

    func serve() -> Int32 {
        Thread.detachNewThread { [self] in idleWatch() }
        while let line = readLine() {
            guard let data = line.data(using: .utf8),
                  let request = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { continue }
            let id: Any = request["id"] ?? NSNull()
            var reply: [String: Any]
            do {
                guard let op = request["op"] as? String else { throw CLIError("no op") }
                if op == "quit" {
                    write(["id": id, "ok": true])
                    lock.withLock { stopEncoder() }
                    return 0
                }
                if op == "render" {
                    renderSlots.wait()
                    let request = UncheckedSendable(request)
                    Thread.detachNewThread { [self] in
                        defer { renderSlots.signal() }
                        var reply: [String: Any]
                        do { reply = try render(request.value) } catch {
                            reply = ["ok": false, "error": String("\(error)".prefix(500))]
                        }
                        reply["id"] = request.value["id"] ?? NSNull()
                        write(reply)
                    }
                    continue
                }
                if op == "ask" {
                    // A question runs apart from the request loop: retrieval is quick, but the answer takes seconds to
                    // minutes, and typing must keep being answered. Its pieces go out as events (no id); the whole
                    // answer arrives as this request's reply when it's done.
                    let request = UncheckedSendable(request)
                    Thread.detachNewThread { [self] in
                        var reply: [String: Any]
                        do { reply = try ask(request.value) } catch {
                            reply = ["ok": false, "error": String("\(error)".prefix(500))]
                        }
                        reply["id"] = request.value["id"] ?? NSNull()
                        write(reply)
                    }
                    continue
                }
                if op == "ask_stop" {
                    cancelAsk()
                    reply = ["ok": true]
                    reply["id"] = id
                    write(reply)
                    continue
                }
                reply = try lock.withLock { try handle(op, request) }
            } catch {
                reply = ["ok": false, "error": String("\(error)".prefix(500))]
            }
            reply["id"] = id
            write(reply)
        }
        lock.withLock { stopEncoder() }
        return 0
    }

    private func handle(_ op: String, _ request: [String: Any]) throws -> [String: Any] {
        switch op {
        case "search":
            let text = request["q"] as? String ?? ""
            let code = request["code"] as? Bool ?? false
            let kinds = (request["kinds"] as? [String]).map { Set($0.compactMap(FileKind.init(rawValue:))) }
            let limit = request["limit"] as? Int ?? 40
            let wantMeaning = request["meaning"] as? Bool ?? true
            let prefixLast = request["prefix_last"] as? Bool ?? false
            let started = Date()
            var vector: [Float]?
            var warning: String?
            if wantMeaning, !text.isEmpty {
                vector = self.vector(for: text, code: code)
                // Vectors from another model or runtime must never meet: keyword-only then, and say so once.
                if vector != nil, let indexed = (code ? codeSearcher : searcher)?.vectorSource,
                   let source = encoder?.info.vectorSource, indexed != source {
                    vector = nil
                    if !warnedAboutSource {
                        warning = "meaning search is off: the index was built with \(indexed), the encoder is \(source)"
                        warnedAboutSource = true
                    }
                }
            }
            let embedded = Date()
            let hits: [SearchHit]
            if code {
                guard let codeSearcher else { return ["hits": [], "strong": 0, "meaning": false] }
                hits = try codeSearcher.search(text, queryVector: vector, limit: limit, prefixLast: prefixLast).filter {
                    FolderSelection.isSearched($0.path, folders: codeRoots, skipped: codeSkipped)
                        && FileManager.default.fileExists(atPath: $0.path)
                }
            } else {
                hits = try searcher.search(text, queryVector: vector, kinds: kinds, limit: limit, prefixLast: prefixLast)
                    .filter {
                        FolderSelection.isSearched($0.path, folders: roots, skipped: skipped)
                            && !types.contains(($0.path as NSString).pathExtension.lowercased())
                            && FileManager.default.fileExists(atPath: $0.path)
                    }
            }
            var reply: [String: Any] = [
                "hits": hits.map { hit in
                    var fields = hitFields(hit)
                    // A Gmail email carries its attachments beside its text: say what they are, so
                    // the result shows the PJ and not only the mail.
                    if let attachments = mailAttachments(of: hit.path) {
                        fields["attachments"] = attachments
                    }
                    return fields
                },
                "strong": Searcher.strongCount(hits), "meaning": vector != nil,
                "ms": ["embed": Int(embedded.timeIntervalSince(started) * 1000),
                       "search": Int(Date().timeIntervalSince(embedded) * 1000)],
            ]
            if let warning { reply["warning"] = warning }
            return reply
        case "embed_ahead":
            _ = vector(for: request["q"] as? String ?? "", code: request["code"] as? Bool ?? false)
            return ["ok": true]
        case "text":
            guard let segment = (request["segment"] as? NSNumber)?.int64Value else { throw CLIError("which segment?") }
            let code = request["code"] as? Bool ?? false
            return ["text": try (code ? codeSearcher : searcher)?.text(ofSegment: segment) ?? NSNull()]
        case "reload":
            let hadVectors = searcher.vectorsLoaded
            searcher = try Searcher(store: store, loadVectors: hadVectors)
            if let codeStore {
                codeSearcher = try Searcher(store: codeStore, loadVectors: codeSearcher?.vectorsLoaded ?? false)
            } else {
                try openCode()
            }
            return ["ok": true, "vectors": searcher.vectorCount, "code_vectors": codeSearcher?.vectorCount ?? 0]
        case "summaries":
            let code = request["code"] as? Bool ?? false
            return ["roots": (code ? codeRoots : roots).map { summary(of: $0, in: code ? codeStore : store) }]
        case "folders":
            if let value = request["roots"] as? [String] { roots = value.map { Arguments.folderURL($0).path } }
            if let value = request["skipped"] as? [String] { skipped = value.map { Arguments.folderURL($0).path } }
            if let value = request["types"] as? [String] { types = IndexOptions.extensions(value.joined(separator: ",")) }
            if let value = request["code_roots"] as? [String] { codeRoots = value.map { Arguments.folderURL($0).path } }
            if let value = request["code_skipped"] as? [String] { codeSkipped = value.map { Arguments.folderURL($0).path } }
            if codeRoots.isEmpty {
                codeSearcher = nil
                codeStore = nil
            } else if codeSearcher == nil {
                try openCode()
            }
            return ["ok": true]
        case "prewarm":
            lastQuery = Date()
            _ = runningEncoder()
            if !searcher.vectorsLoaded { try searcher.reload() }
            return ["ok": true, "encoder": encoderState, "vectors": searcher.vectorCount]
        case "status":
            var reply: [String: Any] = ["encoder": encoderState, "vectors": searcher.vectorsLoaded ? searcher.vectorCount : 0,
                                        "code_vectors": codeSearcher?.vectorsLoaded == true ? codeSearcher!.vectorCount : 0,
                                        "index": store.file.path]
            // What's in the index, as the index helper counts it: a shell knows it before any indexing runs.
            if let counts = try? store.counts() {
                var files = 0, searchable = 0, pending = 0
                for states in counts.byKindAndState.values {
                    for (state, count) in states {
                        files += count
                        if state == "done" || state == "partial" { searchable += count }
                        if state == "pending" { pending += count }
                    }
                }
                reply.merge(["files": files, "searchable": searchable, "pending": pending, "unfinished": counts.unfinished]) { $1 }
            }
            return reply
        default:
            throw CLIError("unknown op \(op)")
        }
    }

    // MARK: Asking (the chat model over the index)

    private var chatModel: LlamaChat?
    private let chatLock = NSLock()
    private var askStop = false
    /// When the last question touched the chat model: after `chatIdleSeconds` of quiet it's released again (its
    /// 2.5 GB of memory and GPU back), and the next question reloads it (told as "Waking Qwen3 up").
    private var chatLastUsed = Date.distantPast
    private let chatIdleSeconds: TimeInterval = 120

    /// Stops the answer in flight, at its next token: the shell asks this when a new question starts or Escape ends it.
    private func cancelAsk() {
        chatLock.lock()
        askStop = true
        chatLock.unlock()
    }

    /// The bare words of a question: question words and stop words out, so a keyword search can hit what the
    /// question's meaning alone misses ("where is my GTA folder" → "gta folder").
    private static let questionWords: Set<String> = [
        // English
        "what", "where", "when", "which", "who", "whom", "whose", "why", "how", "is", "are", "was", "were", "be",
        "do", "does", "did", "can", "could", "should", "would", "will", "the", "a", "an", "my", "our", "your", "of",
        "in", "on", "at", "to", "for", "with", "and", "or", "it", "its", "this", "that", "these", "those", "there",
        // French
        "qui", "que", "quoi", "où", "ou", "quel", "quelle", "quels", "quelles", "est", "sont", "je", "tu", "il",
        "elle", "on", "ne", "pas", "le", "la", "les", "un", "une", "des", "du", "de", "mon", "ma", "mes", "ton",
        "ta", "tes", "son", "sa", "ses", "pour", "avec", "dans", "sur", "sans", "c", "d", "j", "l", "s", "t", "y",
        "en", "au", "aux", "ce", "cet", "cette", "ces", "ai", "as", "a", "ont", "fait", "peux", "peut", "vois",
        "voir", "trouve", "trouver", "dis", "dire", "me", "m", "plus", "moins", "tout", "tous", "me",
        // The question's own frame words: left in, they drag the keyword search toward whatever
        // mentions a time or a duration ("combien temps dure …" was ranking insurance contracts
        // over the document the question named).
        "combien", "comment", "pourquoi", "temps", "dure", "durer", "pendant", "depuis", "quelque",
    ]

    static func keywords(of text: String) -> String {
        text.lowercased()
            .split(whereSeparator: { !($0.isLetter || $0.isNumber) })
            .map(String.init)
            .filter { $0.count >= 2 && !questionWords.contains($0) }
            .prefix(8)
            .joined(separator: " ")
    }

    /// One question, answered over the index: the best matches retrieved exactly as a search retrieves them, their
    /// passages handed to the chat model (Qwen3), the answer streamed as `ask_token` events and returned whole.
    private func ask(_ request: [String: Any]) throws -> [String: Any] {
        let started = Date()
        let tag = request["tag"] as? String ?? ""
        let text = request["q"] as? String ?? ""
        let code = request["code"] as? Bool ?? false
        guard !text.isEmpty else { throw CLIError("what should I answer?") }
        chatLock.lock()
        askStop = false
        chatLastUsed = Date()
        chatLock.unlock()

        emit(["event": "ask_state", "tag": tag, "state": "searching"])
        // Retrieval, in three passes and merged: the question's meaning first (its vector, when the encoder is
        // ready), then its bare words — "where is my GTA folder" embedded whole pulls in whatever reads like a
        // question, while the words alone hit the text that says GTA — and then the paths themselves, since a
        // folder's name answers "where is my …" even when its files hold no text (a game folder can be pictures).
        let words = Self.keywords(of: text)
        let hits: [SearchHit] = try lock.withLock {
            let vector = self.vector(for: text, code: code)
            func search(_ text: String, _ vector: [Float]?) -> [SearchHit] {
                if code {
                    guard let codeSearcher else { return [] }
                    return (try? codeSearcher.search(text, queryVector: vector, limit: 8, prefixLast: false)) ?? []
                }
                return (try? searcher.search(text, queryVector: vector, limit: 8, prefixLast: false)) ?? []
            }
            // The two passes interleaved, not appended: word matches appended after all the meaning
            // matches never made it into the passages — a question whose meaning leans toward the
            // wrong files (a fee question pulling every fee document at once) was answered from
            // those alone. Interleaved, the words that name the question stand a chance beside the
            // meaning that frames it.
            let meaningHits = search(text, vector)
            let wordHits = (!words.isEmpty && words != text) ? search(words, nil) : []
            var found: [SearchHit] = []
            for index in 0..<Swift.max(meaningHits.count, wordHits.count) {
                if index < meaningHits.count {
                    found.append(meaningHits[index])
                }
                if index < wordHits.count {
                    let hit = wordHits[index]
                    if !found.contains(where: { $0.segmentID == hit.segmentID }) {
                        found.append(hit)
                    }
                }
            }
            return found.filter {
                if code {
                    return FolderSelection.isSearched($0.path, folders: codeRoots, skipped: codeSkipped)
                        && FileManager.default.fileExists(atPath: $0.path)
                }
                return FolderSelection.isSearched($0.path, folders: roots, skipped: skipped)
                    && !types.contains(($0.path as NSString).pathExtension.lowercased())
                    && FileManager.default.fileExists(atPath: $0.path)
            }
        }
        // The passages to answer from: the best match of each file, cut to what fits the context beside the question.
        var passages: [String] = []
        var sources: [[String: Any]] = []
        for hit in hits.prefix(6) {
            let body = (try? (code ? codeSearcher : searcher)?.text(ofSegment: hit.segmentID)) ?? hit.excerpt ?? ""
            let cut = body.prefix(1600)
            guard !cut.isEmpty else { continue }
            passages.append("[\(sources.count + 1)] \(hit.path)\n\(cut)")
            sources.append(["path": hit.path, "kind": hit.kind.rawValue, "segment": hit.segmentID])
        }
        // Files whose path says what was asked, for the "where is…" questions the content search can't answer.
        var pathNames: [String] = []
        if !words.isEmpty, !code {
            for word in words.split(separator: " ").prefix(3) {
                for record in ((try? store.files(pathContains: String(word), under: roots)) ?? []).prefix(6) {
                    if !pathNames.contains(record.path) { pathNames.append(record.path) }
                }
            }
        }
        for path in pathNames.prefix(8) {
            sources.append(["path": path, "kind": "doc", "segment": -1])
        }

        let chat: LlamaChat
        do {
            chat = try loadChat(tag)
        } catch {
            // Not downloaded yet: the shell offers its download (the panel asks `chat_model_state` too).
            return ["ok": true, "missing_model": true, "error": String("\(error)".prefix(300))]
        }
        emit(["event": "ask_state", "tag": tag, "state": "generating"])
        let system = "You are CornerDesk's assistant, answering from the person's own files. Answer in the language "
            + "of the question. Use the excerpts when they hold the answer, and name the files you use by their path. "
            + "Each excerpt starts with the file's path — for a \"where is…\" question the paths say where things "
            + "are, so answer from them even when the excerpt's text is about something else. When the excerpts don't "
            + "hold it, say so plainly instead of guessing. Be brief: a few sentences, more only when the question "
            + "asks for detail."
        var question = text
        if !passages.isEmpty {
            question += "\n\nExcerpts from the person's files:\n\n" + passages.joined(separator: "\n\n")
        }
        if !pathNames.isEmpty {
            question += "\n\nFiles whose path matches the question (their content may say nothing — the path is "
                + "the answer):\n" + pathNames.map { "- \($0)" }.joined(separator: "\n")
        }
        let answer = try chat.ask(messages: [("system", system), ("user", question)], maxTokens: 900,
                                  onToken: { piece in emit(["event": "ask_token", "tag": tag, "token": piece]) },
                                  isCancelled: {
            self.chatLock.lock()
            defer { self.chatLock.unlock() }
            return self.askStop
        })
        chatLock.lock()
        let stopped = askStop
        chatLock.unlock()
        return ["ok": true, "answer": answer, "sources": sources, "stopped": stopped,
                "ms": ["total": Int(Date().timeIntervalSince(started) * 1000)]]
    }

    /// The chat model, loaded once and kept (a reload of 2.5 GB costs seconds).
    private func loadChat(_ tag: String) throws -> LlamaChat {
        chatLock.lock()
        let loaded = chatModel
        chatLock.unlock()
        if let loaded { return loaded }
        emit(["event": "ask_state", "tag": tag, "state": "loading"])
        let fresh = try LlamaChat.load(log: log)
        chatLock.lock()
        chatModel = fresh
        chatLock.unlock()
        return fresh
    }

    private func write(_ fields: [String: Any]) {
        output.withLock { emit(fields) }
    }

    /// What's indexed under one folder, as the Mac app's `Engine.rootSummaries` counts it: its files by state and kind.
    private func summary(of root: String, in store: IndexStore?) -> [String: Any] {
        let folder = URL(fileURLWithPath: root)
        let missing = !Arguments.isFolder(folder)
        var fields: [String: Any] = ["path": root, "missing": missing, "unreadable": !missing && !Arguments.isReadable(folder)]
        var states = ["indexed": 0, "pending": 0, "failed": 0, "skipped": 0, "unfinished": 0]
        var kinds: [String: Int] = [:]
        var skippedReasons: [String: Int] = [:]   // why files were skipped once read ("no text", "silent or shorter than 2 s")
        let files = (try? store?.files(under: [root])) ?? []
        for file in files {
            kinds[file.kind.rawValue, default: 0] += 1
            switch file.state {
            case "done": states["indexed", default: 0] += 1
            case "partial":
                states["indexed", default: 0] += 1
                states["unfinished", default: 0] += 1
            case "pending": states["pending", default: 0] += 1
            case "failed": states["failed", default: 0] += 1
            default:
                states["skipped", default: 0] += 1
                skippedReasons[file.detail ?? "not read", default: 0] += 1
            }
        }
        fields.merge(states) { $1 }
        fields["files"] = files.count
        fields["kinds"] = kinds
        fields["skipped_reasons"] = skippedReasons
        return fields
    }

    // MARK: Previews

    private func render(_ request: [String: Any]) throws -> [String: Any] {
        guard let path = request["path"] as? String else { throw CLIError("which file?") }
        let kind = request["kind"] as? String ?? "image"
        let loc = (request["loc"] as? NSNumber)?.doubleValue
        let pixels = min(max(request["pixels"] as? Int ?? 1024, 32), 2048)
        let modified = (try? FileManager.default.attributesOfItem(atPath: path)[.modificationDate] as? Date)?
            .timeIntervalSince1970 ?? 0
        let key = "\(path)|\(modified)|\(kind)|\(loc ?? -1)|\(pixels)"
        if let done = renderLock.withLock({ rendered[key] }), FileManager.default.fileExists(atPath: done) {
            return ["image": done]
        }
        let image = try PreviewImages.make(PreviewImages.Kind(rawValue: kind) ?? .image, of: path, at: loc,
                                           pixels: pixels, in: previews)
        renderLock.withLock { rendered[key] = image }
        return ["image": image]
    }

    // MARK: The query encoder

    /// The query's vector (cached), or nil when the encoder can't run: keyword results still work.
    private func vector(for text: String, code: Bool) -> [Float]? {
        lastQuery = Date()
        let key = (code ? "code\u{0}" : "") + text
        if let cached = vectorCache[key] { return cached }
        guard let encoder = runningEncoder() else { return nil }
        do {
            let values = try encoder.embedTexts([code ? Prompts.codeQuery(text) : Prompts.query(text)]).first ?? []
            if vectorCache.count > 256 { vectorCache.removeAll() }
            vectorCache[key] = values
            return values
        } catch {
            FileHandle.standardError.write(Data("encoder: \(error)\n".utf8))
            stopEncoder()   // the next query starts a new one
            return nil
        }
    }

    private func runningEncoder() -> (any Embedder)? {
        if let encoder { return encoder }
        guard encoderState != "unavailable" else { return nil }
        encoderState = "starting"
        do {
            let started = Date()
            let worker = try makeEmbedder(textOnly: true, log: log, qos: .userInitiated)
            encoder = worker
            encoderState = "ready"
            write(["event": "encoder", "state": "ready", "seconds": (Date().timeIntervalSince(started) * 100).rounded() / 100,
                  "source": worker.info.vectorSource])
            return worker
        } catch {
            encoderState = "unavailable"
            write(["event": "encoder", "state": "unavailable", "error": String("\(error)".prefix(300))])
            return nil
        }
    }

    private func stopEncoder() {
        encoder?.close()
        encoder = nil
        vectorCache.removeAll()
        if encoderState != "unavailable" { encoderState = "stopped" }
    }

    /// After `idleSeconds` without a query the model and the vectors go (their memory back to the system); after twice
    /// that, the process goes too: what a Swift process keeps after freeing its big buffers is still tens of MB, and a
    /// shell restarts it on the next request (the first search then pays the start).
    private func idleWatch() {
        while true {
            Thread.sleep(forTimeInterval: 1)
            lock.withLock {
                let idle = Date().timeIntervalSince(lastQuery)
                if idle > 2 * idleSeconds {
                    write(["event": "exit", "reason": "idle"])
                    // Not exit(): on Linux it waits for stdin's lock, which the main thread holds in readLine, for ever.
                    // Events go straight to the file descriptor, so there's nothing to flush.
                    _exit(0)
                }
                // The chat model's memory and GPU back go again after a couple of quiet minutes; the next question
                // reloads it (and says so). A generation in flight holds its own reference, so this never frees
                // one mid-answer.
                chatLock.lock()
                if chatModel != nil, Date().timeIntervalSince(chatLastUsed) > chatIdleSeconds { chatModel = nil }
                chatLock.unlock()
                guard encoder != nil || searcher.vectorsLoaded, idle > idleSeconds else { return }
                stopEncoder()
                searcher.releaseVectors()
                codeSearcher?.releaseVectors()
                write(["event": "encoder", "state": "stopped", "reason": "idle"])
            }
        }
    }
}

/// A value handed to another thread that only that thread uses from then on.
private struct UncheckedSendable<Value>: @unchecked Sendable {
    let value: Value
    init(_ value: Value) { self.value = value }
}

/// The attachments of a Gmail email that turned up in a search: the files the message left beside
/// its text, so a result can name the PJ it carried. Nil for anything that isn't an email with
/// attachments down.
func mailAttachments(of path: String) -> [String]? {
    let url = URL(fileURLWithPath: path)
    let folder = url.deletingLastPathComponent()
    guard folder.lastPathComponent == "gmail",
          url.lastPathComponent.hasPrefix("gmail-"), url.lastPathComponent.hasSuffix(".txt") else { return nil }
    let id = String(url.lastPathComponent.dropFirst("gmail-".count).dropLast(4))
    let dir = folder.appendingPathComponent("attachments").appendingPathComponent(id)
    guard let items = try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil,
            options: [.skipsHiddenFiles]) else { return nil }
    let names = items.map { $0.lastPathComponent }.sorted()
    return names.isEmpty ? nil : names
}

/// A hit as JSON: what `cornerdesk search --json` prints, plus what a shell's preview needs.
func hitFields(_ hit: SearchHit) -> [String: Any] {
    var row: [String: Any] = ["path": hit.path, "kind": hit.kind.rawValue, "segment": hit.segment.rawValue,
                              "segment_id": hit.segmentID, "score": hit.score, "modified": hit.modified,
                              "size": hit.size, "info": hit.info]
    if let z = hit.z { row["z"] = z }
    if let cosine = hit.cosine { row["cosine"] = cosine }
    if let rank = hit.keywordRank { row["keyword_rank"] = rank }
    if let loc = hit.loc { row["loc"] = loc }
    if let end = hit.locEnd { row["loc_end"] = end }
    if let focus = hit.focus { row["focus"] = focus }
    if let excerpt = hit.excerpt { row["excerpt"] = excerpt }
    return row
}

func searchService(_ args: Arguments) throws -> Int32 {
    let service = try SearchService(
        index: args.indexFolder,
        roots: args.positional.map { Arguments.folderURL($0).path },
        skipped: (args.lists["--exclude"] ?? []).map { Arguments.folderURL($0).path },
        types: IndexOptions.extensions((args.lists["--exclude-ext"] ?? []).joined(separator: ",")),
        codeRoots: (args.lists["--code-root"] ?? []).map { Arguments.folderURL($0).path },
        codeSkipped: (args.lists["--code-exclude"] ?? []).map { Arguments.folderURL($0).path },
        // An hour of quiet before the encoder and the vectors go: five minutes meant every question
        // asked after a coffee came back seconds late, the model reloading and the vectors coming
        // back from the system, for a memory saving nobody was waiting for.
        idleSeconds: args.values["--encoder-idle"].flatMap(Double.init) ?? 3600)
    emit(["event": "ready", "index": args.indexFolder.path])
    return service.serve()
}
