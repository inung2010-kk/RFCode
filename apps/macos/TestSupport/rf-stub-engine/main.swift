import Foundation

// Test-only engine stand-in; never shipped. S1b: bundle layout only (reads stdin to EOF, exits 0).
// S2b adds the stub modes (echo, crash, ignore-eof, …).
while FileHandle.standardInput.availableData.isEmpty == false {}
exit(0)
