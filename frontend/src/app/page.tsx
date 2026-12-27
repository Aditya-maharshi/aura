"use client";

import { FormEvent, useCallback, useEffect, useRef, useState } from "react";
import {
  createRoom,
  getMe,
  issueRoomToken,
  joinRoom,
  listRoomSessions,
  listRooms,
  login,
  logout,
  register,
  Room,
  RoomSessionInfo,
  User,
} from "@/lib/api";
import { SessionSummaryView } from "@/components/SessionSummaryView";
import { StatusBar } from "@/components/StatusBar";
import { VoiceRoom } from "@/components/VoiceRoom";

interface ActiveSession {
  room: Room;
  livekitUrl: string;
  token: string;
}

interface SummaryTarget {
  room: Room;
  sessionId: string;
}

function formatSessionDate(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString([], {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export default function HomePage() {
  const [user, setUser] = useState<User | null>(null);
  const [bootLoading, setBootLoading] = useState(true);
  const [authMode, setAuthMode] = useState<"login" | "register">("login");

  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [authLoading, setAuthLoading] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);

  const [rooms, setRooms] = useState<Room[]>([]);
  const [roomsLoading, setRoomsLoading] = useState(false);
  const [roomsError, setRoomsError] = useState<string | null>(null);

  const [newRoomName, setNewRoomName] = useState("");
  const [inviteCode, setInviteCode] = useState("");
  const [roomActionLoading, setRoomActionLoading] = useState(false);

  const [consentRoom, setConsentRoom] = useState<Room | null>(null);
  const [consentChecked, setConsentChecked] = useState(false);
  const [tokenLoading, setTokenLoading] = useState(false);
  const [tokenError, setTokenError] = useState<string | null>(null);

  const [activeSession, setActiveSession] = useState<ActiveSession | null>(null);
  const [summaryTarget, setSummaryTarget] = useState<SummaryTarget | null>(null);

  const [expandedRoomId, setExpandedRoomId] = useState<string | null>(null);
  const [roomSessions, setRoomSessions] = useState<
    Record<string, RoomSessionInfo[]>
  >({});
  const [sessionsLoadingRoomId, setSessionsLoadingRoomId] = useState<
    string | null
  >(null);
  const [sessionsErrorByRoom, setSessionsErrorByRoom] = useState<
    Record<string, string | null>
  >({});
  const historyAbortRef = useRef<AbortController | null>(null);

  const refreshRooms = useCallback(async () => {
    setRoomsLoading(true);
    setRoomsError(null);
    try {
      const next = await listRooms();
      setRooms(next);
    } catch (err) {
      setRoomsError(
        err instanceof Error ? err.message : "Failed to load rooms.",
      );
    } finally {
      setRoomsLoading(false);
    }
  }, []);

  const loadRoomSessions = useCallback(async (roomId: string) => {
    historyAbortRef.current?.abort();
    const controller = new AbortController();
    historyAbortRef.current = controller;

    setSessionsLoadingRoomId(roomId);
    setSessionsErrorByRoom((prev) => ({ ...prev, [roomId]: null }));

    try {
      const sessions = await listRoomSessions(roomId, controller.signal);
      if (controller.signal.aborted) return;
      setRoomSessions((prev) => ({ ...prev, [roomId]: sessions }));
    } catch (err) {
      if (controller.signal.aborted) return;
      setSessionsErrorByRoom((prev) => ({
        ...prev,
        [roomId]:
          err instanceof Error
            ? err.message
            : "Failed to load session history.",
      }));
    } finally {
      if (!controller.signal.aborted) {
        setSessionsLoadingRoomId((curr) => (curr === roomId ? null : curr));
      }
    }
  }, []);

  useEffect(() => {
    let active = true;
    async function loadSession() {
      try {
        const me = await getMe();
        if (!active) return;
        setUser(me);
        await refreshRooms();
      } catch {
        if (!active) return;
        setUser(null);
      } finally {
        if (active) setBootLoading(false);
      }
    }
    void loadSession();
    return () => {
      active = false;
      historyAbortRef.current?.abort();
    };
  }, [refreshRooms]);

  const handleAuthSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setAuthLoading(true);
    setAuthError(null);
    try {
      const nextUser =
        authMode === "login"
          ? await login({ email, password })
          : await register({ email, password, display_name: displayName });
      setUser(nextUser);
      setPassword("");
      await refreshRooms();
    } catch (err) {
      setAuthError(
        err instanceof Error ? err.message : "Authentication failed.",
      );
    } finally {
      setAuthLoading(false);
    }
  };

  const handleLogout = async () => {
    setRoomsError(null);
    try {
      await logout();
      setUser(null);
      setRooms([]);
      setConsentRoom(null);
      setActiveSession(null);
      setSummaryTarget(null);
      setExpandedRoomId(null);
      setRoomSessions({});
    } catch (err) {
      setRoomsError(err instanceof Error ? err.message : "Sign out failed.");
    }
  };

  const handleCreateRoom = async (e: FormEvent) => {
    e.preventDefault();
    setRoomActionLoading(true);
    setRoomsError(null);
    try {
      const room = await createRoom(newRoomName);
      setNewRoomName("");
      setRooms((prev) => [room, ...prev.filter((r) => r.id !== room.id)]);
    } catch (err) {
      setRoomsError(
        err instanceof Error ? err.message : "Failed to create room.",
      );
    } finally {
      setRoomActionLoading(false);
    }
  };

  const handleJoinRoom = async (e: FormEvent) => {
    e.preventDefault();
    setRoomActionLoading(true);
    setRoomsError(null);
    try {
      const room = await joinRoom(inviteCode);
      setInviteCode("");
      setRooms((prev) => [room, ...prev.filter((r) => r.id !== room.id)]);
    } catch (err) {
      setRoomsError(
        err instanceof Error ? err.message : "Failed to join room.",
      );
    } finally {
      setRoomActionLoading(false);
    }
  };

  const handleEnterWithConsent = async () => {
    if (!consentRoom || !consentChecked) return;
    setTokenLoading(true);
    setTokenError(null);
    try {
      const { livekit_url, token } = await issueRoomToken(consentRoom.id, true);
      setSummaryTarget(null);
      setActiveSession({
        room: consentRoom,
        livekitUrl: livekit_url,
        token,
      });
      setConsentRoom(null);
      setConsentChecked(false);
    } catch (err) {
      setTokenError(
        err instanceof Error ? err.message : "Failed to get room token.",
      );
    } finally {
      setTokenLoading(false);
    }
  };

  const handleToggleHistory = (roomId: string) => {
    if (expandedRoomId === roomId) {
      historyAbortRef.current?.abort();
      setExpandedRoomId(null);
      return;
    }
    setExpandedRoomId(roomId);
    void loadRoomSessions(roomId);
  };

  if (activeSession) {
    return (
      <VoiceRoom
        room={activeSession.room}
        livekitUrl={activeSession.livekitUrl}
        token={activeSession.token}
        onLeave={() => {
          const roomId = activeSession.room.id;
          setActiveSession(null);
          if (expandedRoomId === roomId) {
            void loadRoomSessions(roomId);
          }
        }}
        onSessionEnded={(sessionId) => {
          const endedRoom = activeSession.room;
          setActiveSession(null);
          setSummaryTarget({ room: endedRoom, sessionId });
        }}
      />
    );
  }

  if (summaryTarget) {
    return (
      <SessionSummaryView
        room={summaryTarget.room}
        sessionId={summaryTarget.sessionId}
        onBackToLobby={() => {
          const roomId = summaryTarget.room.id;
          setSummaryTarget(null);
          if (expandedRoomId === roomId) {
            void loadRoomSessions(roomId);
          }
        }}
      />
    );
  }

  return (
    <main className="mx-auto flex min-h-screen max-w-3xl flex-col gap-6 px-4 py-10">
      <header className="flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
        <div>
          <p className="text-xs uppercase tracking-[0.2em] text-[#46C9F5]">
            AURA
          </p>
          <h1 className="mt-1 text-2xl font-semibold">Real-Time Voice Room</h1>
        </div>
        {user && (
          <div className="flex items-center gap-3 text-sm">
            <span className="text-[#F5F7FA]/80">{user.display_name}</span>
            <button
              type="button"
              onClick={() => void handleLogout()}
              className="rounded-lg border border-white/15 bg-[#151A24] px-3 py-1.5 text-xs hover:border-white/30"
            >
              Sign out
            </button>
          </div>
        )}
      </header>

      <StatusBar
        connection="disconnected"
        micEnabled={false}
        aiState="listening"
      />

      {bootLoading ? (
        <section className="rounded-2xl border border-white/10 bg-[#151A24] p-6 text-sm text-[#F5F7FA]/70">
          Checking session...
        </section>
      ) : !user ? (
        <section className="rounded-2xl border border-white/10 bg-[#151A24] p-6">
          <div className="mb-5 flex gap-2">
            <button
              type="button"
              onClick={() => {
                setAuthMode("login");
                setAuthError(null);
              }}
              className={`rounded-lg px-4 py-2 text-sm font-medium ${
                authMode === "login"
                  ? "bg-[#46C9F5] text-[#090B10]"
                  : "bg-[#090B10] text-[#F5F7FA]/75"
              }`}
            >
              Sign in
            </button>
            <button
              type="button"
              onClick={() => {
                setAuthMode("register");
                setAuthError(null);
              }}
              className={`rounded-lg px-4 py-2 text-sm font-medium ${
                authMode === "register"
                  ? "bg-[#46C9F5] text-[#090B10]"
                  : "bg-[#090B10] text-[#F5F7FA]/75"
              }`}
            >
              Create account
            </button>
          </div>

          <form onSubmit={(e) => void handleAuthSubmit(e)} className="grid gap-4">
            {authMode === "register" && (
              <label className="grid gap-1.5 text-sm">
                <span className="text-[#F5F7FA]/80">Display name</span>
                <input
                  type="text"
                  required
                  value={displayName}
                  onChange={(e) => setDisplayName(e.target.value)}
                  className="rounded-lg border border-white/15 bg-[#090B10] px-3 py-2 text-sm outline-none focus:border-[#46C9F5]"
                  placeholder="Aditya"
                />
              </label>
            )}

            <label className="grid gap-1.5 text-sm">
              <span className="text-[#F5F7FA]/80">Email</span>
              <input
                type="email"
                required
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                className="rounded-lg border border-white/15 bg-[#090B10] px-3 py-2 text-sm outline-none focus:border-[#46C9F5]"
                placeholder="you@example.com"
              />
            </label>

            <label className="grid gap-1.5 text-sm">
              <span className="text-[#F5F7FA]/80">
                Password {authMode === "register" ? "(min 8 characters)" : ""}
              </span>
              <input
                type="password"
                required
                minLength={authMode === "register" ? 8 : 1}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                className="rounded-lg border border-white/15 bg-[#090B10] px-3 py-2 text-sm outline-none focus:border-[#46C9F5]"
              />
            </label>

            {authError && (
              <div
                role="alert"
                className="rounded-lg border border-red-500/40 bg-red-500/10 px-3 py-2 text-sm text-red-200"
              >
                {authError}
              </div>
            )}

            <button
              type="submit"
              disabled={authLoading}
              className="mt-1 rounded-lg bg-[#46C9F5] px-4 py-2.5 text-sm font-medium text-[#090B10] disabled:opacity-50"
            >
              {authLoading
                ? "Please wait..."
                : authMode === "login"
                  ? "Sign in"
                  : "Create account"}
            </button>
          </form>
        </section>
      ) : (
        <div className="grid gap-6">
          <div className="grid gap-4 sm:grid-cols-2">
            <form
              onSubmit={(e) => void handleCreateRoom(e)}
              className="grid gap-3 rounded-2xl border border-white/10 bg-[#151A24] p-5"
            >
              <h2 className="text-sm font-medium">Create a room</h2>
              <input
                type="text"
                required
                value={newRoomName}
                onChange={(e) => setNewRoomName(e.target.value)}
                placeholder="Design review"
                className="rounded-lg border border-white/15 bg-[#090B10] px-3 py-2 text-sm outline-none focus:border-[#46C9F5]"
              />
              <button
                type="submit"
                disabled={roomActionLoading}
                className="rounded-lg bg-[#46C9F5] px-4 py-2 text-sm font-medium text-[#090B10] disabled:opacity-50"
              >
                {roomActionLoading ? "Working..." : "Create"}
              </button>
            </form>

            <form
              onSubmit={(e) => void handleJoinRoom(e)}
              className="grid gap-3 rounded-2xl border border-white/10 bg-[#151A24] p-5"
            >
              <h2 className="text-sm font-medium">Join by invite code</h2>
              <input
                type="text"
                required
                value={inviteCode}
                onChange={(e) => setInviteCode(e.target.value)}
                placeholder="AB12CD34"
                className="rounded-lg border border-white/15 bg-[#090B10] px-3 py-2 font-mono text-sm uppercase outline-none focus:border-[#46C9F5]"
              />
              <button
                type="submit"
                disabled={roomActionLoading}
                className="rounded-lg border border-[#46C9F5]/50 bg-[#46C9F5]/15 px-4 py-2 text-sm font-medium text-[#46C9F5] disabled:opacity-50"
              >
                {roomActionLoading ? "Working..." : "Join"}
              </button>
            </form>
          </div>

          {roomsError && (
            <div
              role="alert"
              className="rounded-xl border border-red-500/40 bg-red-500/10 px-4 py-3 text-sm text-red-200"
            >
              {roomsError}
            </div>
          )}

          <section className="rounded-2xl border border-white/10 bg-[#151A24] p-5">
            <div className="mb-4 flex items-center justify-between">
              <h2 className="text-sm font-medium">Your rooms</h2>
              <button
                type="button"
                onClick={() => void refreshRooms()}
                disabled={roomsLoading}
                className="text-xs text-[#46C9F5] hover:underline disabled:opacity-50"
              >
                {roomsLoading ? "Refreshing..." : "Refresh"}
              </button>
            </div>

            {roomsLoading && rooms.length === 0 ? (
              <p className="text-sm text-[#F5F7FA]/60">Loading rooms...</p>
            ) : rooms.length === 0 ? (
              <p className="text-sm text-[#F5F7FA]/60">
                No rooms yet. Create one above or join with an invite code.
              </p>
            ) : (
              <ul className="grid gap-3">
                {rooms.map((room) => {
                  const isExpanded = expandedRoomId === room.id;
                  const sessions = roomSessions[room.id] ?? [];
                  const isSessionsLoading = sessionsLoadingRoomId === room.id;
                  const sessionsError = sessionsErrorByRoom[room.id] ?? null;

                  return (
                    <li
                      key={room.id}
                      className="rounded-xl border border-white/10 bg-[#090B10]/60 px-4 py-3"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-3">
                        <div>
                          <p className="text-sm font-medium">{room.name}</p>
                          <p className="text-xs text-[#F5F7FA]/55">
                            Invite:{" "}
                            <span className="font-mono text-[#F5F7FA]">
                              {room.invite_code}
                            </span>
                          </p>
                        </div>
                        <div className="flex flex-wrap items-center gap-2">
                          <button
                            type="button"
                            onClick={() => handleToggleHistory(room.id)}
                            aria-expanded={isExpanded}
                            className="rounded-lg border border-white/15 bg-[#151A24] px-3 py-2 text-xs font-medium text-[#F5F7FA]/85 hover:border-white/30"
                          >
                            {isExpanded ? "Hide history" : "Past calls"}
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setConsentRoom(room);
                              setConsentChecked(false);
                              setTokenError(null);
                            }}
                            className="rounded-lg bg-[#9878FF] px-4 py-2 text-sm font-medium text-[#090B10]"
                          >
                            Enter room
                          </button>
                        </div>
                      </div>

                      {isExpanded && (
                        <div className="mt-3 border-t border-white/10 pt-3">
                          <div className="mb-2 flex items-center justify-between">
                            <span className="text-xs font-medium text-[#F5F7FA]/75">
                              Session history
                            </span>
                            <button
                              type="button"
                              onClick={() => void loadRoomSessions(room.id)}
                              disabled={isSessionsLoading}
                              className="text-xs text-[#46C9F5] hover:underline disabled:opacity-50"
                            >
                              {isSessionsLoading ? "Loading..." : "Refresh"}
                            </button>
                          </div>

                          {sessionsError && (
                            <div
                              role="alert"
                              className="mb-2 rounded-lg border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-200"
                            >
                              {sessionsError}
                            </div>
                          )}

                          {isSessionsLoading && sessions.length === 0 ? (
                            <p className="text-xs text-[#F5F7FA]/55">
                              Loading past calls...
                            </p>
                          ) : sessions.length === 0 ? (
                            <p className="text-xs text-[#F5F7FA]/55">
                              No sessions recorded for this room yet.
                            </p>
                          ) : (
                            <ul className="grid gap-2">
                              {sessions.map((session) => (
                                <li
                                  key={session.id}
                                  className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/10 bg-[#151A24] px-3 py-2 text-xs"
                                >
                                  <div className="flex flex-wrap items-center gap-2">
                                    <span className="text-[#F5F7FA]/85">
                                      {formatSessionDate(session.started_at)}
                                    </span>
                                    <span
                                      className={`rounded-full px-2 py-0.5 text-[10px] font-medium capitalize ${
                                        session.ended_at === null
                                          ? "bg-[#46C9F5]/20 text-[#46C9F5]"
                                          : session.summary_status === "ready"
                                            ? "bg-[#46C9F5]/15 text-[#46C9F5]"
                                            : session.summary_status ===
                                                "pending"
                                              ? "bg-[#9878FF]/20 text-[#C6B5FF]"
                                              : session.summary_status ===
                                                  "failed"
                                                ? "bg-red-500/20 text-red-300"
                                                : "bg-white/10 text-[#F5F7FA]/70"
                                      }`}
                                    >
                                      {session.ended_at === null
                                        ? "Live"
                                        : session.summary_status
                                          ? `Summary: ${session.summary_status}`
                                          : "Ended"}
                                    </span>
                                  </div>

                                  {session.ended_at !== null && (
                                    <button
                                      type="button"
                                      onClick={() =>
                                        setSummaryTarget({
                                          room,
                                          sessionId: session.id,
                                        })
                                      }
                                      className="rounded-md border border-[#9878FF]/50 bg-[#9878FF]/15 px-2.5 py-1 text-xs font-medium text-[#F5F7FA] hover:bg-[#9878FF]/25"
                                    >
                                      View summary
                                    </button>
                                  )}
                                </li>
                              ))}
                            </ul>
                          )}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        </div>
      )}

      {consentRoom && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 px-4"
          role="dialog"
          aria-modal="true"
          aria-labelledby="consent-title"
        >
          <div className="w-full max-w-md rounded-2xl border border-white/15 bg-[#151A24] p-6">
            <h2 id="consent-title" className="text-lg font-semibold">
              Voice consent required
            </h2>
            <p className="mt-2 text-sm text-[#F5F7FA]/80">
              Before joining <strong>{consentRoom.name}</strong>, please confirm
              that your microphone audio may be streamed and transcribed for
              this room so AURA can respond when addressed.
            </p>

            <label className="mt-4 flex items-start gap-2.5 text-sm">
              <input
                type="checkbox"
                checked={consentChecked}
                onChange={(e) => setConsentChecked(e.target.checked)}
                className="mt-1 accent-[#46C9F5]"
              />
              <span>I consent to live audio processing in this room.</span>
            </label>

            {tokenError && (
              <div
                role="alert"
                className="mt-3 rounded-lg border border-red-500/40 bg-red-500/10 px-3 py-2 text-sm text-red-200"
              >
                {tokenError}
              </div>
            )}

            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConsentRoom(null)}
                disabled={tokenLoading}
                className="rounded-lg border border-white/15 px-4 py-2 text-sm"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleEnterWithConsent()}
                disabled={!consentChecked || tokenLoading}
                className="rounded-lg bg-[#46C9F5] px-4 py-2 text-sm font-medium text-[#090B10] disabled:opacity-50"
              >
                {tokenLoading ? "Joining..." : "Agree & join"}
              </button>
            </div>
          </div>
        </div>
      )}
    </main>
  );
}
