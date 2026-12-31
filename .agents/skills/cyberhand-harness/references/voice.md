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

Use Alt+S to switch input modes or Alt+V to speak once and return to text. Alt+Space pauses, Alt+C resumes and Alt+R starts over, even mid-sentence. Type `/` for a command without leaving a recording. Alt+X can finish a take while another window has focus. Dictation still requires a separate send. If transcription fails after the turn service accepts speech, Enter retries the paused take. Cancelling a spoken reply never submits the default choice. When a question and the editor coexist, the recording keys follow the active take, including after a manual pause. Editor commands such as `/retake` always address the main draft. Recording interrupts ordinary narration without discarding the question.

Switching to text, hiding the editor or opening quit confirmation pauses a manual recording. Alt+C can reopen a hidden recording and resume it. Esc cancels the current take. A model change keeps the current recording on its original service. Starting a typed turn or using Continue on another model pauses unsubmitted voice and dictation and moves them to `/unsent`. New questions use the admitted model’s voice settings. Return to the original recording model and dictation service to recover a take. Automatic next-turn capture requires the same conversation and recording destination. Finish or cancel it before changing the pinned conversation.

Questions pause the main recorder. Use Alt+S to park a voice answer, edit text or return to the same take. A spoken question keeps its ID when opened as a card. If the microphone disconnects after capturing samples, resume or send the retained audio.

Spoken requests, guidance and replies stay in the pinned conversation across tools, stops and restarts. The unencrypted JSONL in `agent/sessions/` keeps the original audio even after compaction. Resuming sends active speech to the selected model. The agent can retrieve a specific archived recording on request. Use `/model` to select a compatible model or `/new` for an independent conversation.

## User voice

Off by default. Use only at the user's request with their own recording. This is a speaker reference for the main model. It cannot verify identity or authorize actions.

Open `/user-voice`, **Settings → User voice** or `chh user-voice record`. Voice wake pauses while the card is open. Space starts, pauses or resumes capture on the selected microphone. Speak freely or read the suggested sentence in the interface language. Aim for 5–30 seconds. Press N for another sentence, R to start over, S to save and enable, or Esc to discard unsaved changes.

Use `chh user-voice status` to check `present`, `enabled` and `duration_ms`. Import an existing 16 kHz mono PCM16 WAV with `chh user-voice set FILE` or pipe its raw Base64 to `chh user-voice set -`. Import enables the sample. Use `off` to retain it locally, `on` to reuse it or `clear` to remove it. These changes apply to the next task or call.

The unencrypted Base64 lives in `user-voice.json` in the Harness home. Keep it out of logs and chat. Only an opaque marker enters the session journal. The main model receives the sample with its label once per reconstructed context, including typed turns. An existing session appends it at activation. New sessions and checkpoints put it first. Only native audio inputs qualify. There is no transcription fallback for this sample.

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

For Qwen Realtime, use the complete WSS endpoint without a query string. The client appends the model ID. For `qwen3.8-omni-flash-realtime` on Alibaba Cloud Model Studio in Beijing, replace `{WorkspaceId}` in `wss://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime` with the workspace ID for the key. Other deployments can use different hosts or paths.

Choose a supported voice such as `Tina`. Declare `audio` in `input` for completed 16 kHz mono PCM16 WAV recordings, attachments and dictation. Use `live_audio` in `output` for 24 kHz streamed speech. Add `live_video` to `input` only for live desktop frames. This protocol cannot upload video files.

**Live microphone** requires `live_audio` in the main model's `input`. Manual recording then sends the agent instructions, tool definitions and 40 ms microphone packets before submission. The Live label and `status.live_audio` indicate active transmission. Send commits the recording and starts inference. History and attachments wait for submission. This applies to spoken requests, guidance and answers. Wake recordings wait for acceptance or a manual send. During a task started with `/live`, speech waits for submission because the display uses the same buffer.

Esc, retake and pause close the connection. Previously uploaded samples cannot be recalled. Resume resends the earlier samples. Sending a paused take, a connection loss or a change to the inference budget can require a complete upload. To keep manual recordings local until Send, use only `audio` for audio input.

For ElevenLabs, set `base_url` to the service root, such as `https://api.elevenlabs.io`. Both speech routes supply `/v1` and use `xi-api-key`. Synthesis needs a voice ID. The other speech protocols use Bearer authentication.

Define speech models in `models.json` before selecting them in `app.json`. For direct DeepSeek service, use `https://api.deepseek.com` as `base_url` and select `deepseek-asr` or `deepseek-tts` on the matching model. Supply `api_key_env` or a provider entry in private `auth.json`. The official routes accept an existing `/v1` or `/v1/tools` suffix. Compatible speech gateways receive `/tools/asr` or `/tools/tts` under the configured API base.

**Spoken replies** enable `speak`. In ordinary tasks only explicit read-aloud text goes to the speech model in a separate request. Chat Completions must accept `audio.format` set to `pcm16` and return Base64 audio. Harness plays raw PCM16 or PCM16 WAV. For exact wording, prefer a dedicated synthesis service over a generative model.

Use `/messages` for earlier narration and its original text. Harness stores the PCM sent to the output device and card previews inline in the session JSONL. Interrupted speech can have a shorter recording or text alone. Local playback works without the speech provider and adds nothing to model input. To reference a past reply while recording, type `/timeline`, select the reply and use the attachment shortcut. A speech quote sends the script alongside the new spoken instruction. Treat the journal as private even after compaction.

**Dictation** runs only when the main model cannot take native audio. Finish the recording to upload it. Harness splits long takes for `deepseek-asr` and language models into segments of up to 120 seconds. The complete transcript is one undoable edit. Press Esc to cancel a pending transcription.

## Full-duplex calls

Select the same `qwen-realtime` profile for the main model and `speech.model`. Declare `live_audio` in both `input` and `output`, and set `speech.voice` to a supported voice. Dictation and voice wake are optional.

Only start a call at the user's explicit request. Enter the complete command in an idle text editor and press Enter. Use `/duplex` for microphone audio alone. Use `/duplex --live-screen` only with separate permission to share the entire primary screen. It requires `live_video` input and sends about one frame per second. Neither setting carries over to the next task.

Wait for Listening. The server commits speech after about 500 ms of silence. The microphone stays open during replies and foreground tools. Speaking again stops playback and cancels the foreground operation. Check for partial effects before repeating an action. Independent screenshots and background jobs are unavailable during calls. If a tool returns `tool_media_unavailable`, request text or use an accessibility snapshot. Use a headset if the microphone picks up speaker audio.

Press Esc in the editor, click Stop, hide the editor or run `cyberhand-harness stop` to hang up. In `status`, the `duplex` field shows `connecting`, `listening`, `speaking` (user speech), `thinking`, `playing` or `buffering`. It returns to null after the call. During recovery, `live_audio` and any enabled `live_screen` stay true because capture continues and buffered content can still be uploaded. Hang up to discard unsent buffers.

Harness uses device playback progress to estimate how much of an interrupted reply reached the speaker. It waits for Qwen to acknowledge removal of the old message and confirm each audio fragment before asking for the next answer. Missing acknowledgements or incomplete tool calls require a fresh connection. A provider can retain copies. The model can misinterpret a word cut off mid-syllable.

Near 75% of the token or media limits, Harness summarizes earlier exchanges in batches and tries to keep the last interrupted request, played audio and follow-up together. After a disconnection it attempts up to three consecutive reconnects. Recovery resends uncommitted microphone samples and can resume an unsent reply. An ambiguous request is never automatically repeated. New speech can supersede an outstanding reply.

The service receives instructions, tools, active history and continuous room audio. Accepted utterances and played fragments from interrupted replies remain in the unencrypted conversation log. Screen sharing keeps a budget of 2 to 8 recent distinct reference frames in memory. They can be stale or incomplete and stay out of summaries and logs. Verify the current screen before acting. Summaries, corrections and replay can incur charges.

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

For live dictation, use a `wss://` URL or loopback `ws://` with the same key setting. The service must implement CyberHand's streaming protocol. Manual audio starts streaming when the microphone opens. Partial text replaces the previous hypothesis at the caret. If a pause reaches the local 60-second idle timeout, submitting the take replays the complete audio once to the same endpoint. The final text is one undoable edit. Press Enter again to send. Esc cancels. Automatic wake recordings wait for the turn service before transcription. Only spoken input and replies can use this fallback.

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

With `turn_url`, a completed native take goes to the current question, running task or new request. It never includes a text draft or attachments. If a new request cannot accept the take, it stays paused. Recover interrupted spoken corrections with `/unsent` in the same chat. Rejected or outdated automatic turns are discarded. Dictation always inserts editable text for the user to send.

The detector accepts a JSON text message containing a `keywords` array, then 40 ms binary frames of mono 16 kHz PCM16LE. It signals a hit with `{"event":"wake","keyword":"Hey Computer"}`. The optional turn API accepts a WAV by POST and returns HTTP 200 with a JSON boolean. Return `true` to accept or `false` to keep listening. A service that can distinguish the addressee may instead return two booleans, `finished` and `directed_to_agent`. Completed speech directed elsewhere is discarded. Use `voice_wake.api_key_env` for a Bearer key. Endpoints sharing the key must share a hostname.
