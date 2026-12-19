# Voice input and speech services

## Choose the input behavior

| Main profile and API | Expected behavior |
| --- | --- |
| Can accept audio | Native voice takes priority. The editor narrows and the centered waveform shows the actual signal. Send the recording directly |
| Cannot accept audio, transcription configured | The draft stays visible with a meter on the right. Finish the take to insert editable text at the caret or replace the selection. The user sends it separately |
| Cannot accept audio, no transcription service | Hide the microphone entry point |

An ordinary audio file is an attachment even when it contains speech. Unsupported files stay in the draft with an error. **Only microphone input is eligible for transcription.** This fallback belongs to Harness. An audio output model does not grant audio input to the main profile.

Open `/mic` or right-click the audio control to review devices. Windows uses WASAPI. Linux audio requires PulseAudio or PipeWire-Pulse with `libpulse.so.0`. Check the selected input, OS access and live meter before diagnosing the model.

In native mode, click the waveform to pause, resume the take or record again. Send while recording or paused. Sending leaves voice mode ready. Click to start another take or use the wake shortcut. Switch to the keyboard to recover the text draft. A manual take is limited to ten minutes and kept in memory. Hiding, cancelling, rerecording or switching away discards the unsent recording.

## Configure optional services independently

Merge only requested sections into `app.json` or the existing `app.jsonc`. Replace example hosts, profile names and voices with actual deployments. Use HTTPS or WSS for remote endpoints. HTTP and WS are allowed on loopback. Keep secret values in process environment variables.

### Insert a transcript

```json
{
  "transcription": {
    "url": "https://speech.example.com/transcribe",
    "api_key_env": "TRANSCRIPTION_KEY"
  }
}
```

Use the complete URL. The service receives a Bearer-authenticated multipart POST with one `file` field containing mono 16 kHz PCM16 WAV. Expect HTTP 200 and a JSON object such as `{"text":"Order three boxes"}`. Click the checkmark or press Enter to finish dictating. The whole response is inserted once and can be undone. Cancellation or failure preserves the draft.

### Offer spoken output

Add a model entry to the chosen `chat` or `openai` provider's `models` array in `models.json`.

```json
{"id":"narrate","type":"tts","input":["text"],"output":["audio"]}
```

Point `app.json` to that profile. Here the provider is named `example`.

```json
{"speech":{"model":"example/narrate","voice":"speaker"}}
```

The service must accept `POST /audio/speech` with `model`, `voice`, `input` and `response_format` set to `pcm`. It streams mono 24 kHz signed 16-bit little-endian audio as `audio/pcm` or `application/octet-stream`. The main agent decides when to call `speak`. Enabling output does not automatically narrate every response.

### Configure voice wake

**Enabling listening continuously sends standby microphone audio to the detector.** Confirm that the user wants this and trusts the destination. Configuring endpoints can be done with listening left off.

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

Provide 1 to 16 distinct keywords. If using `voice_wake.api_key_env` for a shared Bearer credential, both hostnames must match. Select a main model and enable either native audio or transcription. Once configured, the listening toggle appears in `/settings`.

1. The detector receives a JSON `keywords` array and 40 ms binary packets of mono 16 kHz signed 16-bit little-endian PCM. A `{"event":"wake"}` message starts a separate take.
2. Pauses trigger WAV POST requests to `turn_url`. Return HTTP 200 with a JSON boolean. True ends the turn. False keeps listening. Silence for eight seconds or exceeding 30 seconds discards the take.
3. A completed native command can submit directly, without the hidden draft or its attachments. Transcription inserts text for the user to send. The stop sequence cancels the active take. A service failure pauses listening until recovery and reload.

Wake detection cannot authenticate a speaker. Pause listening during setup if nearby conversations or media might trigger a command.
