# Voice input and output

Choose a device with `/mic` or right-click the voice control.

| Main model and API | How to use the microphone |
| --- | --- |
| Accept audio | Use the centered waveform. Tap to pause, resume or rerecord. Send while recording or paused. Tap or press Alt+X for the next take |
| Require text, transcription configured | Keep typing alongside the right-hand waveform. Click the checkmark or press Enter to insert the transcript at the caret. Send separately |
| Require text, no transcription | The microphone is hidden |

Native speech takes priority. It sends the recording and attachments, preserving the text draft. Audio attachments go directly to the model and never through transcription.

For continuous conversation, open `/settings` and choose **Record after each reply**. After a native speech request finishes successfully and playback ends, the editor reopens if needed and starts a fresh take. The user still sends it manually. This option is independent of **Keep open after sending** and does not apply to dictation or one-shot speech.

While waiting, `chh status` reports `next_recording_pending` as true and `recording` as `off`. Hiding the editor manually, switching to text, stopping the task or turning off this option cancels the pending take. Starting a take by hand takes precedence.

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

**Live microphone** for manual recording requires `live_audio` in a `qwen-realtime` main model's `input`. Manual recording then sends the agent instructions, tool definitions and 40 ms microphone packets before submission. The Live label and `status.live_audio` indicate active transmission. Send commits the recording and starts inference. History and attachments wait for submission. This applies to spoken requests, guidance and answers. Wake recordings wait for acceptance or a manual send. During a task started with `/live`, speech waits for submission because the display uses the same buffer.

Esc, retake and pause close the connection. Previously uploaded samples cannot be recalled. Resume resends the earlier samples. Sending a paused take, a connection loss or a change to the inference budget can require a complete upload. To keep manual recordings local until Send, use only `audio` for audio input.

The ElevenLabs protocols use `xi-api-key` and synthesis needs a voice ID. The other speech protocols use Bearer authentication. The built-in `deepseek/asr` and `deepseek/tts` profiles use `DEEPSEEK_API_KEY` or the `deepseek` entry in private `auth.json`.

**Spoken replies** enable `speak`. In ordinary tasks only explicit read-aloud text goes to the speech model in a separate request. Chat Completions must accept `audio.format` set to `pcm16` and return Base64 audio. Harness plays raw PCM16 or PCM16 WAV. For exact wording, prefer a dedicated synthesis service over a generative model.

Use `/messages` for earlier narration and its original text. Harness stores the PCM sent to the output device and card previews inline in the session JSONL. Interrupted speech can have a shorter recording or text alone. Local playback works without the speech provider and adds nothing to model input. To reference a past reply while recording, type `/timeline`, select the reply and use the attachment shortcut. A speech quote sends the script alongside the new spoken instruction. Treat the journal as private even after compaction.

**Dictation** runs only when the main model cannot take native audio. Finish the recording to upload it. Harness splits long takes for `deepseek-asr` and language models into segments of up to 120 seconds. The complete transcript is one undoable edit. Press Esc to cancel a pending transcription.

## Full-duplex calls

Use [Skydive](#skydive-desktop-calls) for a WebRTC desktop call. The following instructions cover Qwen Realtime.

Select the same `qwen-realtime` profile for the main model and `speech.model`. Declare `live_audio` in both `input` and `output`, and set `speech.voice` to a supported voice. Dictation and voice wake are optional.

Only start a call at the user's explicit request. Enter the complete command in an idle text editor and press Enter. Use `/duplex` for microphone audio alone. Use `/duplex --live-screen` only with separate permission to share the entire primary screen. It requires `live_video` input and sends about one frame per second. Neither setting carries over to the next task.

Wait for Listening. The server commits speech after about 500 ms of silence. The microphone stays open during replies and foreground tools. Speaking again stops playback and cancels the foreground operation. Check for partial effects before repeating an action. Independent screenshot attachments and background jobs are unavailable during calls. Use a headset if the microphone picks up speaker audio.

Press Esc in the editor, click Stop, hide the editor or run `cyberhand-harness stop` to hang up. In `status`, the `duplex` field shows `connecting`, `listening`, `speaking` (user speech), `thinking`, `playing` or `buffering`. It returns to null after the call. During recovery, `live_audio` and any enabled `live_screen` stay true because capture continues and buffered content can still be uploaded. Hang up to discard unsent buffers.

Harness uses device playback progress to estimate how much of an interrupted reply reached the speaker. It waits for Qwen to acknowledge removal of the old message and confirm each audio fragment before asking for the next answer. Missing acknowledgements or incomplete tool calls require a fresh connection. A provider can retain copies. The model can misinterpret a word cut off mid-syllable.

Near 75% of the token or media limits, Harness summarizes earlier exchanges in batches and tries to keep the last interrupted request, played audio and follow-up together. After a disconnection it attempts up to three consecutive reconnects. Recovery resends uncommitted microphone samples and can resume an unsent reply. An ambiguous request is never automatically repeated. New speech can supersede an outstanding reply.

The service receives instructions, tools, active history and continuous room audio. Accepted utterances and played fragments from interrupted replies remain in the unencrypted conversation log. Screen sharing keeps a budget of 2 to 8 recent distinct reference frames in memory. They can be stale or incomplete and stay out of summaries and logs. Verify the current screen before acting. Summaries, corrections and replay can incur charges.

## Skydive desktop calls

Obtain permission to share the selected screen and let the peer operate the desktop. Agree on microphone and system audio separately. In `models.json` add this entry to a provider's `models`. Substitute an authorized deployment ID, a full HTTPS signaling URL and the model's own key variable. HTTP works on loopback only. Omit the key variable for an unauthenticated local peer.

```json
{
  "id": "screen-assistant",
  "type": "skydive",
  "supports_skydive": true,
  "skydive_url": "https://rtc.example.com/session",
  "api_key_env": "SKYDIVE_API_KEY",
  "input": ["text", "live_video", "live_audio"],
  "output": ["text", "live_audio"]
}
```

Merge `{"skydive":"desktop/screen-assistant"}` into `app.json` with your actual provider and model ID. Reload when idle and verify `skydive_model` in `chh status`. This route is independent of the main model, speech and dictation. See [settings](settings.md) for preferences.

For account-based service discovery, use the following model entry and select `desktop/work` in this example. Replace the example values with the deployment's native application registration for CyberHand. An ordinary ChatGPT login or model API key does not establish access. The local WebRTC tests have not verified the OpenAI service.

```json
{
  "id": "work",
  "type": "skydive",
  "skydive_backend_url": "https://service.example.com/backend",
  "skydive_oauth": {
    "issuer": "https://identity.example.com/tenant",
    "client_id": "registered-native-client",
    "scope": "desktop offline_access",
    "redirect_port": 0
  },
  "input": ["text", "live_video", "live_audio"],
  "output": ["text", "live_audio"]
}
```

Use exactly one of `skydive_url` and `skydive_backend_url`. Either accepts the model's own key variable or `skydive_oauth`. Browser sign-in uses PKCE S256 and `http://127.0.0.1:<port>/oauth/callback`. Set `redirect_port` to the registered port or 0 for an ephemeral port. The issuer must publish same-origin endpoints through OAuth server metadata or OpenID discovery. A discovery backend supplies a same-origin signaling URL through `tbo/primary` and usage through `wham/usage?source=skydive`.

Open `/skydive account` in the idle editor or use Settings or the tray. Choose a local profile per login. Let the user complete sign-in. They can reopen the browser or copy the device code while waiting. Esc cancels. Account operations leave screen and audio sharing off.

- `chh skydive list` and `chh skydive status` are offline. Use `--model PROVIDER/MODEL` to target one profile without changing the selection.
- `chh skydive login` opens the browser. Use `--manual` for a link in a private terminal or `--device` for a code if the issuer supports it. Keep these prompts and the local `skydive/` directory private.
- `chh skydive probe` checks assignment and usage through a discovery backend. `probe --all` contacts each configured backend. Either may refresh a login. A submitted token rotation can finish after cancellation. A successful check cannot guarantee a call.
- `chh skydive logout` forgets one local login. End an active call separately. The browser may stay signed in.

In the idle text editor enter exactly `/skydive` for an open mic or `/skydive --muted` for typing. Append ` --system-audio` only with permission to share the default output device, including other apps and possibly the peer's own voice. The peer can receive a separate track or mixed audio. With multiple displays, choose one before connection. A single display connects immediately. Screen sharing uses H.264 at a target of 15 FPS. Opus carries speech in both directions. The server may reply with ink alone. Wear a headset.

- F1 opens controls. F3 pauses or resumes desktop actions. **Screen and enabled audio remain live during a pause or confirmation.** Use F2 for the mic and F6 for previously authorized system audio. To turn either back on, pause actions first. F7 lists the visible annotations, top layer first. Use the arrow keys and Enter to dismiss one locally. Windows and X11 with pointer tracking also show a close button at the upper left of a hovered drawing. F4 clears all canvases. F5 pauses actions and selects a display. Verify the new screen before resuming.
- Enter sends literal text. A matching receipt clears the draft. A missing receipt after 15 seconds pauses actions. Check what the peer received before resending. Leave approvals to the person at the keyboard. Confirmation expires after 90 seconds. A safety review without a verdict for 90 seconds ends the call.
- The peer detects interruptions. On `audio_clear`, playback and pending old actions stop. Check for partial effects. Esc in the editor, Stop, hiding the editor or `chh stop` ends the call. Verify `live_screen`, `live_audio` and `live_system_audio` are false and `skydive` and `duplex` are null. During calls inspect `shared_display` and `skydive` for media and control state.
- Call memory follows the **pinned local conversation** across accounts, keys, models and endpoints. Use `/new` for an empty conversation and `/resume` to return. Sign-out leaves this memory intact. No account operation uploads the conversation.
- On the next call the selected peer receives the checkpoint, tasks and file records. It can request history in pages of up to 200 items, attachments and tool notes. Only unfinished work retains a live history ID. A different service may be unable to interpret encrypted records. Use a trusted, self-contained local deployment if data must stay on the machine.
- The call archive is `agent/sessions/<pin>.skydive.sqlite` and the notes are `agent/sessions/<pin>.sqlite`. Access prunes expired items and unreferenced attachments. Items with creation times have a default maximum of 30 days. Undated records and notes can remain longer. The main journal records call metadata and the result. Each call has a separate desktop journal. Harness does not record the streams or include earlier main-model messages in signaling. There is no automatic redial or action replay.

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
