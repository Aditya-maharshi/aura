"use client";

import { useEffect, useRef, useState } from "react";
import {
  ConnectionState,
  Participant,
  RemoteTrack,
  RemoteTrackPublication,
  Room,
  RoomEvent,
  Track,
} from "livekit-client";
import type { Room as RoomSummary } from "@/lib/api";
import { AiState, ConnectionStatus, StatusBar } from "./StatusBar";

interface VoiceRoomProps {
  room: RoomSummary;
  livekitUrl: string;
  token: string;
  onLeave: () => void;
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
}: VoiceRoomProps) {
  const lkRoomRef = useRef<Room | null>(null);
  const audioContainerRef = useRef<HTMLDivElement | null>(null);
  const seqRef = useRef(0);

  const [connection, setConnection] = useState<ConnectionStatus>("connecting");
  const [micEnabled, setMicEnabled] = useState(false);
  const [auraMuted, setAuraMuted] = useState(false);
  const [aiState, setAiState] = useState<AiState>("listening");
  const [participants, setParticipants] = useState<ParticipantView[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [micBusy, setMicBusy] = useState(false);
  const [askBusy, setAskBusy] = useState(false);
  const [muteAuraBusy, setMuteAuraBusy] = useState(false);

  useEffect(() => {
    const lkRoom = new Room({
      adaptiveStream: true,
      dynacast: true,
    });
    lkRoomRef.current = lkRoom;

    const audioContainer = audioContainerRef.current;

    const syncParticipants = () => {
      const next: ParticipantView[] = [
        toParticipantView(lkRoom.localParticipant, true),
        ...Array.from(lkRoom.remoteParticipants.values()).map((p) =>
          toParticipantView(p, false),
        ),
      ];
      setParticipants(next);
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
        const msg = parsed as Partial<DataEnvelope<{ state?: unknown }>>;
        if (
          msg.type === "agent.state" &&
          msg.payload &&
          typeof msg.payload.state === "string"
        ) {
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
    lkRoom.on(RoomEvent.ParticipantDisconnected, syncParticipants);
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
      lkRoom.removeAllListeners();
      void lkRoom.disconnect();
      if (audioContainer) {
        audioContainer.innerHTML = "";
      }
      lkRoomRef.current = null;
    };
  }, [livekitUrl, token]);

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

        <button
          type="button"
          onClick={onLeave}
          className="rounded-lg border border-white/15 bg-[#151A24] px-4 py-2 text-sm text-[#F5F7FA] hover:border-white/30"
        >
          Leave room
        </button>
      </header>

      <StatusBar connection={connection} micEnabled={micEnabled} aiState={aiState} />

      {error && (
        <div
          role="alert"
          className="rounded-xl border border-red-500/40 bg-red-500/10 px-4 py-3 text-sm text-red-200"
        >
          {error}
        </div>
      )}

      <section className="rounded-2xl border border-white/10 bg-[#151A24] p-5">
        <div className="mb-4 flex items-center justify-between">
          <h2 className="text-sm font-medium text-[#F5F7FA]/85">
            Participants ({participants.length})
          </h2>
          <span className="text-xs text-[#F5F7FA]/55">Up to 3 humans + AURA</span>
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
          {micBusy ? "Updating..." : micEnabled ? "Mute microphone" : "Unmute microphone"}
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
          {muteAuraBusy ? "Updating..." : auraMuted ? "Unmute AURA" : "Mute AURA"}
        </button>
      </div>

      <div ref={audioContainerRef} className="hidden" aria-hidden="true" />
    </div>
  );
}
