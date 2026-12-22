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

## Select speech models

Merge the desired sections into `app.json`. Dictation, spoken replies and voice wake are off by default. Use HTTPS or WSS for remote services. Run `cyberhand-harness reload` after editing.

Choose profiles from `cyberhand models`. The same Omni profile can run the main conversation and speak. A main model also needs text input, text output and tools.

```json
{
  "model": "gateway/omni",
  "speech": {"model": "gateway/omni", "voice": "coral"},
  "transcription": {"model": "gateway/listen"}
}
```

For a custom service, add the relevant entries to the provider's `models` array in [settings](settings.md). Replace IDs and voice with values the deployment accepts. Set `api` per model to override the provider default. Names do not select a protocol.

```json
[
  {"id":"omni","type":"omni","api":"openai-completions","input":["text","audio"],"output":["text","audio"]},
  {"id":"listen","type":"asr","api":"openai-asr","input":["audio"],"output":["text"]},
  {"id":"narrate","type":"tts","api":"openai-tts","input":["text"],"output":["audio"]}
]
```

| Role | Select a compatible profile |
| --- | --- |
| Dictation | Audio in, text out. Use `openai-asr`, `deepseek-asr`, `elevenlabs-asr`, or a `chat` or `omni` model with `openai-completions`, `openai-responses` or `qwen-realtime` |
| Spoken replies | Text in, `live_audio` out for `qwen-realtime`. Use `audio` out for `openai-tts`, `deepseek-tts`, `elevenlabs-tts` or `openai-completions` |

For Qwen Realtime, use the complete WSS endpoint without a query string. The client appends the model ID. A profile such as `qwen3.8-omni-flash-realtime` can use `Tina` if the deployment provides it. Declare `audio` in `input` for completed 16 kHz mono PCM16 WAV recordings, attachments and dictation. Use `live_audio` in `output` for 24 kHz streamed speech. Add `live_video` to `input` only for live desktop frames. This protocol cannot upload video files.

**Live microphone** requires `live_audio` in the main model's `input`. Manual recording then sends the agent instructions, tool definitions and 40 ms microphone packets before submission. The Live label and `status.live_audio` indicate active transmission. Send commits the recording and starts inference. History and attachments wait for submission. This applies to spoken requests, guidance and answers. Wake recordings wait for acceptance or a manual send. During a task started with `/live`, speech waits for submission because the display uses the same buffer.

Esc, retake and pause close the connection. Previously uploaded samples cannot be recalled. Resume resends the earlier samples. Sending a paused take, a connection loss or a change to the inference budget can require a complete upload. To keep manual recordings local until Send, use only `audio` for audio input.

The ElevenLabs protocols use `xi-api-key` and synthesis needs a voice ID. The other speech protocols use Bearer authentication. The built-in `deepseek/asr` and `deepseek/tts` profiles use `DEEPSEEK_API_KEY` or the `deepseek` entry in private `auth.json`.

**Spoken replies** enable `speak`. In ordinary tasks only explicit read-aloud text goes to the speech model in a separate request. Chat Completions must accept `audio.format` set to `pcm16` and return Base64 audio. Harness plays raw PCM16 or PCM16 WAV. For exact wording, prefer a dedicated synthesis service over a generative model.

**Dictation** runs only when the main model cannot take native audio. Finish the recording to upload it. Harness splits long takes for `deepseek-asr` and language models into segments of up to 120 seconds. The complete transcript is one undoable edit. Press Esc to cancel a pending transcription.

## Full-duplex calls

Select the same `qwen-realtime` profile for the main model and `speech.model`. Declare `live_audio` in both `input` and `output`, and set `speech.voice` to a supported voice. Dictation and voice wake are optional.

Only start a call at the user's explicit request. Enter the complete command in an idle text editor and press Enter. Use `/duplex` for microphone audio alone. Use `/duplex --live-screen` only with separate permission to share the entire primary screen. It requires `live_video` input and sends about one frame per second. Neither setting carries over to the next task.

Wait for Listening. The server detects about 500 ms of silence before answering. Speak during playback to interrupt. The microphone stays open during replies and foreground tools. An interruption can leave partial effects, so check before repeating an action. Independent screenshot attachments and background jobs are unavailable during calls. Use a headset if the microphone picks up speaker audio.

Press Esc in the editor, click Stop, hide the editor or run `cyberhand-harness stop` to hang up. In `status`, check `live_audio` and `live_screen` for each stream. The `duplex` field shows `connecting`, `listening`, `speaking` (user speech), `thinking` or `playing`. It returns to null after the call.

The service receives instructions, tools, active history and continuous room audio. Each accepted utterance is saved in the unencrypted conversation log. Frames stay out of the log. A provider may retain generated speech after a local interruption. Capture pauses for history compaction at 75% of the context window and for one reconnect attempt after an idle disconnect. Wait for Listening before resuming. Replaying history can incur charges. A disconnect during a turn ends the call.

## Custom dictation endpoints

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

## Voice wake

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
