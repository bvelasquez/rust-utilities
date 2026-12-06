-- Spike: send a POSIX file to an existing Messages chat.
-- Usage: osascript send_file.applescript '<chat-guid>' '/absolute/path/to/file'
-- Requires Automation permission for the calling process → Messages.
on run {chatGuid, filePath}
	tell application "Messages"
		set targetChat to chat id chatGuid
		set theFile to POSIX file filePath
		send theFile to targetChat
	end tell
	return "ok"
end run
