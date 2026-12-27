"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import {
  ConnectionState,
  Participant,
  RemoteParticipant,
  RemoteTrack,
  RemoteTrackPublication,
  Room,
  RoomEvent,
  Track,
} from "livekit-client";
import {
  ApiError,
  getSessionTranscript,
  listRoomSessions,
  Room as RoomSummary,
  startAgent,
  stopAgent,
} from "@/lib/api";
import {
  applyTranscriptFinal,
  applyTranscriptPartial,
  createInitialTranscriptState,
  hydrateTranscript,
  refreshSpeakerNames,
  TranscriptState,
} from "@/lib/transcript";
import { LiveTranscript } from "./LiveTranscript";
import { AiState, ConnectionStatus, StatusBar } from "./StatusBar";

interface VoiceRoomProps {
  room: RoomSummary;
  livekitUrl: string;
  token: string;
  onLeave: () => void;
  onSessionEnded: (sessionId: string) => void;
}

interface ParticipantView {
  identity: string;
  name: string;
  isAi: boolean;
  isSpeaking: boolean;
  isLocal: boolean;
}

interface DataEnvelope<
  TPayload extends Record<string, unknown> = Record<string, unknown>,
> {
  v: number;
  type: string;
  seq: number;
  ts: string;
  payload: TPayload;
}

function toParticipantView(p: Participant, isLocal: boolean): ParticipantView {
  return {
    identity: p.identity,
    name: p.name || (p.identity === "aura" ? "AURA" : p.identity),
    isAi: p.identity === "aura",
    isSpeaking: p.isSpeaking,
    isLocal,
  };
}

function mapConnectionState(state: ConnectionState): ConnectionStatus {
  switch (state) {
    case ConnectionState.Connected:
      return "connected";
    case ConnectionState.Connecting:
    case ConnectionState.Reconnecting:
      return "connecting";
    case ConnectionState.Disconnected:
    default:
      return "disconnected";
  }
}

export function VoiceRoom({
  room,
  livekitUrl,
  token,
  onLeave,
  onSessionEnded,
}: VoiceRoomProps) {
  const lkRoomRef = useRef<Room | null>(null);
  const audioContainerRef = useRef<HTMLDivElement | null>(null);
  const seqRef = useRef(0);
  const speakerNamesRef = useRef<Map<string, string>>(new Map());
  const auraWasPresentRef = useRef(false);
  const stoppingAuraRef = useRef(false);
  const agentAbortRef = useRef<AbortController | null>(null);
  const transcriptAbortRef = useRef<AbortController | null>(null);

  const [connection, setConnection] = useState<ConnectionStatus>("connecting");
  const [micEnabled, setMicEnabled] = useState(false);
  const [auraMuted, setAuraMuted] = useState(false);
  const [aiState, setAiState] = useState<AiState>("listening");
  const [participants, setParticipants] = useState<ParticipantView[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [micBusy, setMicBusy] = useState(false);
  const [askBusy, setAskBusy] = useState(false);
  const [muteAuraBusy, setMuteAuraBusy] = useState(false);

  const [sessionId, setSessionId] = useState<string | null>(null);
  const [agentBusy, setAgentBusy] = useState(false);
  const [agentError, setAgentError] = useState<string | null>(null);
  const [staleConflict, setStaleConflict] = useState(false);
  const [auraPresent, setAuraPresent] = useState(false);
  const [auraStoppedNotice, setAuraStoppedNotice] = useState(false);
  const [stopAuraBusy, setStopAuraBusy] = useState(false);
  const [recoverBusy, setRecoverBusy] = useState(false);

  const [transcript, setTranscript] = useState<TranscriptState>(() =>
    createInitialTranscriptState(),
  );
  const [transcriptLoading, setTranscriptLoading] = useState(false);
  const [transcriptError, setTranscriptError] = useState<string | null>(null);

  const hydrateFromServer = useCallback(async (targetSessionId: string) => {
    transcriptAbortRef.current?.abort();
    const controller = new AbortController();
    transcriptAbortRef.current = controller;

    setTranscriptLoading(true);
    setTranscriptError(null);
    try {
      const turns = await getSessionTranscript(
        targetSessionId,
        controller.signal,
      );
      if (controller.signal.aborted) return;
      setTranscript((prev) =>
        hydrateTranscript(prev, turns, speakerNamesRef.current),
      );
    } catch (err) {
      if (controller.signal.aborted) return;
      setTranscriptError(
        err instanceof Error ? err.message : "Failed to load room transcript.",
      );
    } finally {
      if (!controller.signal.aborted) {
        setTranscriptLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    if (!sessionId) return;
    const activeSessionId = sessionId;
    transcriptAbortRef.current?.abort();
    const controller = new AbortController();
    transcriptAbortRef.current = controller;
    let active = true;

    async function hydrateInitial() {
      try {
        const turns = await getSessionTranscript(
          activeSessionId,
          controller.signal,
        );
        if (!active || controller.signal.aborted) return;
        setTranscript((prev) =>
          hydrateTranscript(prev, turns, speakerNamesRef.current),
        );
        setTranscriptError(null);
      } catch (err) {
        if (!active || controller.signal.aborted) return;
        setTranscriptError(
          err instanceof Error
            ? err.message
            : "Failed to load room transcript.",
        );
      } finally {
        if (active && !controller.signal.aborted) {
          setTranscriptLoading(false);
        }
      }
    }

    void hydrateInitial();
    return () => {
      active = false;
      controller.abort();
    };
  }, [sessionId]);

  const ensureAgentStarted = useCallback(async () => {
    agentAbortRef.current?.abort();
    const controller = new AbortController();
    agentAbortRef.current = controller;

    setAgentBusy(true);
    setAgentError(null);
    setStaleConflict(false);
    setAuraStoppedNotice(false);

    try {
      const res = await startAgent(room.id, controller.signal);
      if (controller.signal.aborted) return;
      setSessionId(res.session_id);
    } catch (err) {
      if (controller.signal.aborted) return;

      if (
        err instanceof ApiError &&
        (err.status === 409 || err.code === "already_running")
      ) {
        try {
          const sessions = await listRoomSessions(room.id, controller.signal);
          if (controller.signal.aborted) return;
          const active = sessions.find((s) => s.ended_at === null);
          if (active) {
            setSessionId(active.id);
            setStaleConflict(true);
          } else {
            setAgentError(
              "AURA session conflict occurred, but no active session was found.",
            );
          }
        } catch (lookupErr) {
          if (controller.signal.aborted) return;
          setAgentError(
            lookupErr instanceof Error
              ? lookupErr.message
              : "Failed to resolve active AURA session.",
          );
        }
      } else {
        setAgentError(
          err instanceof ApiError && err.status === 503
            ? "AURA worker is currently unavailable. Room audio still works — you can retry connecting AURA."
            : err instanceof Error
              ? err.message
              : "Could not start AURA for this room.",
        );
      }
    } finally {
      if (!controller.signal.aborted) {
        setAgentBusy(false);
      }
    }
  }, [room.id]);

  useEffect(() => {
    const lkRoom = new Room({
      adaptiveStream: true,
      dynacast: true,
    });
    lkRoomRef.current = lkRoom;
    auraWasPresentRef.current = false;
    stoppingAuraRef.current = false;
    speakerNamesRef.current = new Map([["aura", "AURA"]]);

    const audioContainer = audioContainerRef.current;

    const syncParticipants = () => {
      const allParticipants: Participant[] = [
        lkRoom.localParticipant,
        ...Array.from(lkRoom.remoteParticipants.values()),
      ];

      const names = speakerNamesRef.current;
      names.set("aura", "AURA");
      for (const p of allParticipants) {
        if (p.identity === "aura") {
          names.set("aura", "AURA");
        } else if (p.name && p.name.trim().length > 0) {
          names.set(p.identity, p.name);
        }
      }

      const next: ParticipantView[] = [
        toParticipantView(lkRoom.localParticipant, true),
        ...Array.from(lkRoom.remoteParticipants.values()).map((p) =>
          toParticipantView(p, false),
        ),
      ];
      setParticipants(next);

      const isAuraInRoom = lkRoom.remoteParticipants.has("aura");
      setAuraPresent(isAuraInRoom);
      if (isAuraInRoom) {
        auraWasPresentRef.current = true;
        setAuraStoppedNotice(false);
        setStaleConflict(false);
      }

      setTranscript((prev) => refreshSpeakerNames(prev, names));
    };

    const handleParticipantDisconnected = (participant: RemoteParticipant) => {
      syncParticipants();
      if (
        participant.identity === "aura" &&
        auraWasPresentRef.current &&
        !stoppingAuraRef.current
      ) {
        setAuraStoppedNotice(true);
      }
    };

    const handleTrackSubscribed = (
      track: RemoteTrack,
      publication: RemoteTrackPublication,
    ) => {
      if (track.kind === Track.Kind.Audio && audioContainer) {
        const el = track.attach();
        el.dataset.trackSid = publication.trackSid;
        audioContainer.appendChild(el);
      }
      syncParticipants();
    };

    const handleTrackUnsubscribed = (track: RemoteTrack) => {
      track.detach().forEach((el) => el.remove());
      syncParticipants();
    };

    const handleDataReceived = (payload: Uint8Array) => {
      try {
        const decoded = new TextDecoder().decode(payload);
        const parsed: unknown = JSON.parse(decoded);
        if (typeof parsed !== "object" || parsed === null) return;
        const msg = parsed as Partial<DataEnvelope<Record<string, unknown>>>;
        if (
          msg.v !== 1 ||
          typeof msg.type !== "string" ||
          typeof msg.payload !== "object" ||
          msg.payload === null
        ) {
          return;
        }

        if (msg.type === "agent.state") {
          const s = msg.payload.state;
          if (
            s === "listening" ||
            s === "thinking" ||
            s === "speaking" ||
            s === "error"
          ) {
            setAiState(s);
          } else if (s === "interrupted") {
            setAiState("listening");
          }
          return;
        }

        if (msg.type === "transcript.partial") {
          const speakerId = msg.payload.speaker_id;
          const text = msg.payload.text;
          if (
            typeof msg.seq === "number" &&
            typeof speakerId === "string" &&
            typeof text === "string"
          ) {
            setTranscript((prev) =>
              applyTranscriptPartial(
                prev,
                {
                  seq: msg.seq as number,
                  speakerId,
                  text,
                  ts: typeof msg.ts === "string" ? msg.ts : undefined,
                },
                speakerNamesRef.current,
              ),
            );
          }
          return;
        }

        if (msg.type === "transcript.final") {
          const turnId = msg.payload.turn_id;
          const speakerId = msg.payload.speaker_id;
          const text = msg.payload.text;
          if (
            typeof msg.seq === "number" &&
            typeof turnId === "string" &&
            typeof speakerId === "string" &&
            typeof text === "string"
          ) {
            setTranscript((prev) =>
              applyTranscriptFinal(
                prev,
                {
                  turnId,
                  speakerId,
                  text,
                  seq: msg.seq as number,
                  ts:
                    typeof msg.ts === "string"
                      ? msg.ts
                      : new Date().toISOString(),
                },
                speakerNamesRef.current,
              ),
            );
          }
        }
        // Ignore unknown message types cleanly per contract C4.
      } catch {
        // Ignore non-JSON data channel packets per contract C4.
      }
    };

    lkRoom.on(RoomEvent.ConnectionStateChanged, (state) => {
      setConnection(mapConnectionState(state));
      syncParticipants();
    });
    lkRoom.on(RoomEvent.ParticipantConnected, syncParticipants);
    lkRoom.on(
      RoomEvent.ParticipantDisconnected,
      handleParticipantDisconnected,
    );
    lkRoom.on(RoomEvent.ActiveSpeakersChanged, syncParticipants);
    lkRoom.on(RoomEvent.TrackSubscribed, handleTrackSubscribed);
    lkRoom.on(RoomEvent.TrackUnsubscribed, handleTrackUnsubscribed);
    lkRoom.on(RoomEvent.DataReceived, handleDataReceived);

    let cancelled = false;

    async function connect() {
      try {
        setError(null);
        setConnection("connecting");
        await lkRoom.connect(livekitUrl, token);
        if (cancelled) {
          await lkRoom.disconnect();
          return;
        }
        setConnection("connected");
        syncParticipants();

        void ensureAgentStarted();

        await lkRoom.localParticipant.setMicrophoneEnabled(true);
        if (!cancelled) {
          setMicEnabled(true);
        }
      } catch (err) {
        if (!cancelled) {
          setConnection("error");
          setError(
            err instanceof Error
              ? err.message
              : "Failed to connect to the voice room.",
          );
        }
      }
    }

    void connect();

    return () => {
      cancelled = true;
      agentAbortRef.current?.abort();
      transcriptAbortRef.current?.abort();
      lkRoom.removeAllListeners();
      void lkRoom.disconnect();
      if (audioContainer) {
        audioContainer.innerHTML = "";
      }
      lkRoomRef.current = null;
    };
  }, [ensureAgentStarted, livekitUrl, token]);

  const nextSeq = () => {
    seqRef.current += 1;
    return seqRef.current;
  };

  const publishCommand = async (
    type: "agent.ask" | "agent.mute",
    payload: Record<string, unknown>,
  ) => {
    const lkRoom = lkRoomRef.current;
    if (!lkRoom || connection !== "connected") {
      throw new Error("Not connected to the voice room.");
    }
    const envelope: DataEnvelope = {
      v: 1,
      type,
      seq: nextSeq(),
      ts: new Date().toISOString(),
      payload,
    };
    const bytes = new TextEncoder().encode(JSON.stringify(envelope));
    await lkRoom.localParticipant.publishData(bytes, { reliable: true });
  };

  const toggleMic = async () => {
    const lkRoom = lkRoomRef.current;
    if (!lkRoom || micBusy) return;
    setMicBusy(true);
    setError(null);
    try {
      const next = !micEnabled;
      await lkRoom.localParticipant.setMicrophoneEnabled(next);
      setMicEnabled(next);
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not toggle microphone.",
      );
    } finally {
      setMicBusy(false);
    }
  };

  const askAura = async () => {
    if (connection !== "connected" || askBusy) return;
    setAskBusy(true);
    setError(null);
    try {
      await publishCommand("agent.ask", {});
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not send Ask AURA command.",
      );
    } finally {
      setAskBusy(false);
    }
  };

  const toggleAuraMute = async () => {
    if (connection !== "connected" || muteAuraBusy) return;
    setMuteAuraBusy(true);
    setError(null);
    const nextMuted = !auraMuted;
    try {
      await publishCommand("agent.mute", { muted: nextMuted });
      setAuraMuted(nextMuted);
    } catch (err) {
      setError(
        err instanceof Error
          ? err.message
          : "Could not send Mute AURA command.",
      );
    } finally {
      setMuteAuraBusy(false);
    }
  };

  const resolveLatestSessionId = useCallback(async (): Promise<
    string | null
  > => {
    if (sessionId) return sessionId;
    try {
      const sessions = await listRoomSessions(room.id);
      return sessions[0]?.id ?? null;
    } catch {
      return null;
    }
  }, [room.id, sessionId]);

  const handleStopAura = async () => {
    if (stopAuraBusy) return;
    setStopAuraBusy(true);
    stoppingAuraRef.current = true;
    setError(null);

    try {
      await stopAgent(room.id);
      const targetSessionId = await resolveLatestSessionId();
      await lkRoomRef.current?.disconnect();
      if (targetSessionId) {
        onSessionEnded(targetSessionId);
      } else {
        onLeave();
      }
    } catch (err) {
      stoppingAuraRef.current = false;
      setError(
        err instanceof Error ? err.message : "Could not stop AURA session.",
      );
    } finally {
      setStopAuraBusy(false);
    }
  };

  const handleRecoverStaleSession = async () => {
    if (recoverBusy) return;
    setRecoverBusy(true);
    setAgentError(null);
    try {
      await stopAgent(room.id);
      setSessionId(null);
      setStaleConflict(false);
      await ensureAgentStarted();
    } catch (err) {
      setAgentError(
        err instanceof Error
          ? err.message
          : "Could not recover stale AURA session.",
      );
    } finally {
      setRecoverBusy(false);
    }
  };

  const handleViewSummaryAfterAuraStop = async () => {
    const targetSessionId = await resolveLatestSessionId();
    await lkRoomRef.current?.disconnect();
    if (targetSessionId) {
      onSessionEnded(targetSessionId);
    } else {
      onLeave();
    }
  };

  const showStaleBanner = staleConflict && !auraPresent && !auraStoppedNotice;

  return (
    <div className="mx-auto flex min-h-screen max-w-3xl flex-col gap-6 px-4 py-8">
      <header className="flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
        <div>
          <p className="text-xs uppercase tracking-[0.2em] text-[#46C9F5]">
            AURA Voice Room
          </p>
          <h1 className="mt-1 text-2xl font-semibold">{room.name}</h1>
          <p className="mt-0.5 text-xs text-[#F5F7FA]/60">
            Invite code:{" "}
            <span className="font-mono text-[#F5F7FA]">{room.invite_code}</span>
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={onLeave}
            disabled={stopAuraBusy}
            className="rounded-lg border border-white/15 bg-[#151A24] px-4 py-2 text-sm text-[#F5F7FA] hover:border-white/30 disabled:opacity-50"
          >
            Leave room
          </button>
          <button
            type="button"
            onClick={() => void handleStopAura()}
            disabled={stopAuraBusy}
            className="rounded-lg border border-[#9878FF]/55 bg-[#9878FF]/15 px-4 py-2 text-sm font-medium text-[#F5F7FA] hover:bg-[#9878FF]/25 disabled:opacity-50"
          >
            {stopAuraBusy ? "Stopping AURA..." : "Stop AURA"}
          </button>
        </div>
      </header>

      <StatusBar
        connection={connection}
        micEnabled={micEnabled}
        aiState={aiState}
      />

      {error && (
        <div
          role="alert"
          className="rounded-xl border border-red-500/40 bg-red-500/10 px-4 py-3 text-sm text-red-200"
        >
          {error}
        </div>
      )}

      {agentError && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-amber-400/40 bg-amber-500/10 px-4 py-3 text-sm text-amber-100"
        >
          <span>{agentError}</span>
          <button
            type="button"
            onClick={() => void ensureAgentStarted()}
            disabled={agentBusy}
            className="rounded-lg bg-[#9878FF] px-3.5 py-1.5 text-xs font-medium text-[#090B10] disabled:opacity-50"
          >
            {agentBusy ? "Connecting AURA..." : "Retry AURA"}
          </button>
        </div>
      )}

      {showStaleBanner && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[#9878FF]/45 bg-[#9878FF]/10 px-4 py-3 text-sm text-[#F5F7FA]"
        >
          <span>
            An active AURA session already exists for this room, but AURA is not
            currently connected.
          </span>
          <button
            type="button"
            onClick={() => void handleRecoverStaleSession()}
            disabled={recoverBusy}
            className="rounded-lg bg-[#9878FF] px-3.5 py-1.5 text-xs font-medium text-[#090B10] disabled:opacity-50"
          >
            {recoverBusy ? "Recovering..." : "Recover / Stop stale session"}
          </button>
        </div>
      )}

      {auraStoppedNotice && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[#46C9F5]/45 bg-[#46C9F5]/10 px-4 py-3 text-sm text-[#F5F7FA]"
        >
          <span>AURA stopped for this room.</span>
          <button
            type="button"
            onClick={() => void handleViewSummaryAfterAuraStop()}
            className="rounded-lg bg-[#46C9F5] px-3.5 py-1.5 text-xs font-medium text-[#090B10]"
          >
            View summary
          </button>
        </div>
      )}

      <section className="rounded-2xl border border-white/10 bg-[#151A24] p-5">
        <div className="mb-4 flex items-center justify-between">
          <h2 className="text-sm font-medium text-[#F5F7FA]/85">
            Participants ({participants.length})
          </h2>
          <span className="text-xs text-[#F5F7FA]/55">
            {agentBusy ? "Starting AURA..." : "Up to 3 humans + AURA"}
          </span>
        </div>

        {participants.length === 0 ? (
          <p className="text-sm text-[#F5F7FA]/60">
            Connecting to room audio...
          </p>
        ) : (
          <ul className="grid gap-3 sm:grid-cols-2">
            {participants.map((p) => (
              <li
                key={p.identity}
                className={`flex items-center justify-between rounded-xl border px-4 py-3 ${
                  p.isAi
                    ? "border-[#9878FF]/45 bg-[#9878FF]/10"
                    : "border-white/10 bg-[#090B10]/60"
                }`}
              >
                <div>
                  <p className="text-sm font-medium">
                    {p.name}
                    {p.isLocal ? " (you)" : ""}
                  </p>
                  <p className="text-xs text-[#F5F7FA]/55">
                    {p.isAi ? "AI Assistant" : "Participant"}
                  </p>
                </div>
                <span
                  className={`h-2.5 w-2.5 rounded-full ${
                    p.isSpeaking
                      ? p.isAi
                        ? "bg-[#9878FF]"
                        : "bg-[#46C9F5]"
                      : "bg-white/20"
                  }`}
                  title={p.isSpeaking ? "Speaking" : "Silent"}
                />
              </li>
            ))}
          </ul>
        )}
      </section>

      <LiveTranscript
        transcript={transcript}
        loading={transcriptLoading}
        error={transcriptError}
        onRetryHydrate={
          sessionId ? () => void hydrateFromServer(sessionId) : undefined
        }
      />

      <div className="flex flex-wrap items-center gap-3">
        <button
          type="button"
          onClick={() => void toggleMic()}
          disabled={connection !== "connected" || micBusy}
          className={`rounded-xl px-5 py-2.5 text-sm font-medium disabled:cursor-not-allowed disabled:opacity-50 ${
            micEnabled
              ? "bg-[#46C9F5] text-[#090B10]"
              : "border border-white/15 bg-[#151A24] text-[#F5F7FA]"
          }`}
        >
          {micBusy
            ? "Updating..."
            : micEnabled
              ? "Mute microphone"
              : "Unmute microphone"}
        </button>

        <button
          type="button"
          onClick={() => void askAura()}
          disabled={connection !== "connected" || askBusy}
          className="rounded-xl bg-[#9878FF] px-5 py-2.5 text-sm font-medium text-[#090B10] hover:bg-[#9878FF]/90 disabled:cursor-not-allowed disabled:opacity-50"
        >
          {askBusy ? "Asking..." : "Ask AURA"}
        </button>

        <button
          type="button"
          onClick={() => void toggleAuraMute()}
          disabled={connection !== "connected" || muteAuraBusy}
          aria-pressed={auraMuted}
          className={`rounded-xl border px-5 py-2.5 text-sm font-medium disabled:cursor-not-allowed disabled:opacity-50 ${
            auraMuted
              ? "border-[#9878FF] bg-[#9878FF]/20 text-[#F5F7FA]"
              : "border-[#9878FF]/45 bg-[#151A24] text-[#F5F7FA] hover:border-[#9878FF]"
          }`}
        >
          {muteAuraBusy
            ? "Updating..."
            : auraMuted
              ? "Unmute AURA"
              : "Mute AURA"}
        </button>
      </div>

      <div ref={audioContainerRef} className="hidden" aria-hidden="true" />
    </div>
  );
}
