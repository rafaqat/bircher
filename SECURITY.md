# Security

Bircher records meetings and keeps the audio, the transcripts and the notes on the Mac. A fault that shows
this data to another person or program is a security problem.

## Report a problem

Do not open a public issue for a security problem.

Use the private report of GitHub: open the "Security" tab of the repository and select "Report a
vulnerability". Only the maintainer sees the report.

Include these items:

- The version or the commit that you used, and the macOS version.
- The steps that show the problem.
- What an attacker gets: which data, or which permission.

Do not include a real recording or a real transcript. A synthetic example is sufficient.

Bircher is a volunteer project. The maintainer answers as soon as possible and gives no fixed time.

## Supported versions

Only the newest commit of the `master` branch gets security fixes.

## What is a security problem

- A program or a person without your macOS account reads meeting data, the database key or an audio key.
- A program other than the app uses the microphone or the system-audio permission of Bircher (see "Sidecar
  trust" in `docs/architecture.md`).
- A program that you did not allow reads meetings through the local MCP server or its socket.
- Text from a meeting, a calendar event or a model changes what an exported file or the app window does.
- A model file or the llama.cpp server is accepted although it does not have the pinned SHA-256.
- Data leaves the Mac, other than the downloads that `README.md` names.

## What is not a security problem

- A program that runs as you on your Mac can read what you can read. The encryption protects copies of the
  files, not a running session. `README.md` says this in "Known limits".
- The start time in `capture.json`, the folder names and the file sizes are not encrypted.
- Wrong words in a transcript or a wrong line in a note. Report these as normal issues.
