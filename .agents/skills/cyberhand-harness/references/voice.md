# Voice input and output

Choose a device with `/mic` or right-click the voice control.

| Main model and API | How to use the microphone |
| --- | --- |
| Accept audio | Use the centered waveform. Tap to pause, resume or rerecord. Send while recording or paused. Tap or press Alt+X for the next take |
| Require text, transcription configured | Keep typing alongside the right-hand waveform. Click the checkmark or press Enter to insert the transcript at the caret. Send separately |
| Require text, no transcription | The microphone is hidden |

Native speech takes priority. It sends the recording and attachments, preserving the text draft. Switch back with the keyboard icon. Switching away or hiding discards an unsent recording. Audio attachments go directly to the model and never through transcription.

Spoken requests, guidance and replies stay in the pinned conversation across tools, stops and restarts. The unencrypted JSONL in `agent/sessions/` keeps the original audio even after compaction. Keep older `.voice` files if the journal references them. Resuming sends active speech to the selected model. The agent can retrieve a specific archived recording on request. Use `/model` to select a compatible model or `/new` for an independent conversation.

## Optional services

Merge the desired sections into `app.json`. All are off by default. Use HTTPS or WSS for remote services. Both built-in DeepSeek services use `DEEPSEEK_API_KEY` or the `deepseek` entry in private `auth.json`.

**Dictation** can use the built-in DeepSeek ASR service. Finish recording to transcribe. Harness splits recordings longer than 120 seconds, then inserts the combined text as one undoable edit. Press Esc to cancel a pending transcription.

```json
{"transcription":{"model":"deepseek/asr"}}
```

For a custom transcription service, replace the model setting with a full endpoint and its own key variable. The service receives a WAV recording in the multipart `file` field and returns JSON with a `text` field.

```json
{
  "transcription": {
    "url": "https://speech.example.com/transcribe",
    "api_key_env": "TRANSCRIPTION_KEY"
  }
}
```

**Spoken replies** enable the agent's `speak` tool. Choose `stella` or `tide` for built-in DeepSeek TTS.

```json
{"speech":{"model":"deepseek/tts","voice":"stella"}}
```

For OpenAI-compatible speech, add a TTS entry to the `chat` or `openai` provider's `models` array in `models.json`. Select `provider/narrate` and a supported voice in `app.json`.

```json
{"id":"narrate","type":"tts","input":["text"],"output":["audio"]}
```

**Voice wake** continuously sends standby microphone audio to the detector when enabled. Configure the detector, turn service and keywords, then enable listening in `/settings` with the user's consent.

```json
{
  "voice_wake": {
    "enabled": false,
    "url": "ws://127.0.0.1:8765/v1/wake",
    "turn_url": "http://127.0.0.1:8765/v1/turn",
    "keywords": ["Hello CyberHand"]
  }
}
```

For services sharing a hostname, `voice_wake.api_key_env` can supply a shared key. A wake phrase starts a separate take. Native speech submits automatically without the hidden draft or attachments. Dictation inserts text for the user to send.
