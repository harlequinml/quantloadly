import Foundation

struct FakeAnswer {
    let result: String
    let delay: Double
    let member: String

    init(_ result: String, delay: Double = 0, isError: Bool = false) {
        self.result = result
        self.delay = delay
        member = isError ? "error" : "result"
    }
}

/// Writes a script that speaks the daemon's protocol over stdio. It answers the listed methods
/// with the given JSON and all others with an empty result.
func makeFakeDaemon(answers: [String: FakeAnswer]) throws -> URL {
    let cases = answers.map { method, answer in
        #"        *'"\#(method)"'*) /bin/sleep \#(answer.delay); member=\#(answer.member); result='\#(answer.result)' ;;"#
    }.joined(separator: "\n")
    let script = #"""
    #!/bin/sh
    while IFS= read -r line; do
        id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
        case "$line" in
    \#(cases)
            *) member=result; result='{}' ;;
        esac
        printf '{"jsonrpc":"2.0","id":%s,"%s":%s}\n' "$id" "$member" "$result"
    done
    """#
    let file = FileManager.default.temporaryDirectory.appendingPathComponent("ql-fake-\(UUID().uuidString)")
    try Data(script.utf8).write(to: file)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: file.path)
    return file
}
