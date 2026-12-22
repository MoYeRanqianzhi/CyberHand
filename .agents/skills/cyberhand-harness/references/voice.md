# Voice input and output

Choose a device with `/mic` or right-click the voice control.

| Main model and API | How to use the microphone |
| --- | --- |
| Accept audio | Use the centered waveform. Tap to pause, resume or rerecord. Send while recording or paused. Tap or press Alt+X for the next take |
| Require text, transcription configured | Keep typing alongside the right-hand waveform. Click the checkmark or press Enter to insert the transcript at the caret. Send separately |
| Require text, no transcription | The microphone is hidden |

Native speech takes priority. It sends the recording and attachments, preserving the text draft. Audio attachments go directly to the model and never through transcription.

Use Alt+S to switch input modes or Alt+V to speak once and return to text. Alt+Space pauses, Alt+C resumes and Alt+R starts over, even mid-sentence. Type `/` for a command without leaving a recording. Alt+X can finish a take while another window has focus. Dictation still requires a separate send.

Switching to text or hiding the editor pauses a manual recording. Return to voice to resume it. Esc cancels the current take. Changing the model or pinned conversation discards unsent audio.

Spoken requests, guidance and replies stay in the pinned conversation across tools, stops and restarts. The unencrypted JSONL in `agent/sessions/` keeps the original audio even after compaction. Resuming sends active speech to the selected model. The agent can retrieve a specific archived recording on request. Use `/model` to select a compatible model or `/new` for an independent conversation.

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

For live dictation, use a `wss://` URL or loopback `ws://` with the same key setting. The service must implement CyberHand's streaming protocol. Manual audio starts streaming when the microphone opens. Partial text replaces the previous hypothesis at the caret. The final text is one undoable edit. Press Enter again to send. Esc cancels. Automatic wake recordings wait for the turn service before transcription. Only spoken input and replies can use this fallback.

**Spoken replies** enable the agent's `speak` tool. Choose `stella` or `tide` for built-in DeepSeek TTS.

```json
{"speech":{"model":"deepseek/tts","voice":"stella"}}
```

For OpenAI-compatible speech, add a TTS entry to the provider's `models` array in `models.json`. Select `provider/narrate` and a supported voice in `app.json`.

```json
{"id":"narrate","type":"tts","api":"openai-tts","input":["text"],"output":["audio"]}
```

**Voice wake** needs a user-provided streaming API. Set `keywords` to a phrase or a list of up to 16 phrases. Replace the example endpoint and phrase, then use `/reload`. Enable listening in `/settings` only with the user's consent. Listening continues with the editor closed or a task running. The local filter parks idle connections and streams likely speech with a short lead and tail. Background voices and other sounds can reach the service. Use `/status` to check the listener. Disable voice wake or quit Harness to stop it.

```json
{
  "voice_wake": {
    "enabled": false,
    "url": "ws://127.0.0.1:8765/v1/wake",
    "turn_url": "http://127.0.0.1:8765/v1/turn",
    "keywords": ["Hey Computer"]
  }
}
```

A matching phrase opens the editor or the pending reply. With native audio, even an open text editor switches to a live waveform and timer. Switch back to the keyboard to recover the draft. Without a supported speech input, the editor stays in text mode.

Omit `turn_url` for manual submission.

With `turn_url`, a completed native take goes to the current question, running task or new request. It never includes a text draft or attachments. Dictation always inserts editable text for the user to send.

The detector accepts a JSON text message containing a `keywords` array, then 40 ms binary frames of mono 16 kHz PCM16LE. It signals a hit with `{"event":"wake","keyword":"Hey Computer"}`. The optional turn API accepts a WAV by POST and returns HTTP 200 with a JSON boolean. Return `true` to accept or `false` to keep listening. A service that can distinguish the addressee may instead return two booleans, `finished` and `directed_to_agent`. Completed speech directed elsewhere is discarded. Use `voice_wake.api_key_env` for a Bearer key. Endpoints sharing the key must share a hostname.
