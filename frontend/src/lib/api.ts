export const API_BASE_URL =
  process.env.NEXT_PUBLIC_API_BASE_URL ?? "http://localhost:8080/api/v1";

export interface User {
  id: string;
  email: string;
  display_name: string;
}

export interface Room {
  id: string;
  name: string;
  invite_code: string;
  owner_id: string;
}

export interface TokenResponse {
  livekit_url: string;
  token: string;
}

export type SummaryStatus = "pending" | "ready" | "failed";

export interface ActionItem {
  owner: string | null;
  task: string;
}

export interface SummaryContent {
  summary: string;
  topics: string[];
  decisions: string[];
  action_items: ActionItem[];
}

export interface SessionSummary {
  session_id: string;
  status: SummaryStatus;
  content: SummaryContent | null;
}

export interface Turn {
  id: string;
  session_id: string;
  seq: number;
  speaker_id: string | null;
  speaker_name: string;
  text: string;
  started_at: string;
  interrupted: boolean;
}

export interface RoomSessionInfo {
  id: string;
  room_id: string;
  started_at: string;
  ended_at: string | null;
  summary_status: SummaryStatus | null;
}

export interface StartAgentResponse {
  session_id: string;
}

export interface ApiErrorPayload {
  error: {
    code: string;
    message: string;
  };
}

export class ApiError extends Error {
  code: string;
  status: number;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

async function apiRequest<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`${API_BASE_URL}${path}`, {
    ...init,
    credentials: "include",
    headers: {
      "Content-Type": "application/json",
      ...init?.headers,
    },
  });

  if (response.status === 204) {
    return undefined as T;
  }

  const data = (await response.json().catch(() => null)) as
    | T
    | ApiErrorPayload
    | null;

  if (!response.ok) {
    const errPayload = data as ApiErrorPayload | null;
    throw new ApiError(
      response.status,
      errPayload?.error?.code ?? "request_failed",
      errPayload?.error?.message ?? `Request failed (${response.status})`,
    );
  }

  return data as T;
}

export function getMe(): Promise<User> {
  return apiRequest<User>("/me", { method: "GET" });
}

export function register(input: {
  email: string;
  password: string;
  display_name: string;
}): Promise<User> {
  return apiRequest<User>("/auth/register", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function login(input: {
  email: string;
  password: string;
}): Promise<User> {
  return apiRequest<User>("/auth/login", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function logout(): Promise<void> {
  return apiRequest<void>("/auth/logout", { method: "POST" });
}

export function listRooms(): Promise<Room[]> {
  return apiRequest<Room[]>("/rooms", { method: "GET" });
}

export function createRoom(name: string): Promise<Room> {
  return apiRequest<Room>("/rooms", {
    method: "POST",
    body: JSON.stringify({ name }),
  });
}

export function joinRoom(invite_code: string): Promise<Room> {
  return apiRequest<Room>("/rooms/join", {
    method: "POST",
    body: JSON.stringify({ invite_code }),
  });
}

export function issueRoomToken(
  roomId: string,
  consent: boolean,
): Promise<TokenResponse> {
  return apiRequest<TokenResponse>(`/rooms/${roomId}/token`, {
    method: "POST",
    body: JSON.stringify({ consent }),
  });
}

export function startAgent(
  roomId: string,
  signal?: AbortSignal,
): Promise<StartAgentResponse> {
  return apiRequest<StartAgentResponse>(`/rooms/${roomId}/agent/start`, {
    method: "POST",
    signal,
  });
}

export function stopAgent(
  roomId: string,
  signal?: AbortSignal,
): Promise<void> {
  return apiRequest<void>(`/rooms/${roomId}/agent/stop`, {
    method: "POST",
    signal,
  });
}

export function listRoomSessions(
  roomId: string,
  signal?: AbortSignal,
): Promise<RoomSessionInfo[]> {
  return apiRequest<RoomSessionInfo[]>(`/rooms/${roomId}/sessions`, {
    method: "GET",
    signal,
  });
}

export function getSessionTranscript(
  sessionId: string,
  signal?: AbortSignal,
): Promise<Turn[]> {
  return apiRequest<Turn[]>(`/sessions/${sessionId}/transcript`, {
    method: "GET",
    signal,
  });
}

export function getSessionSummary(
  sessionId: string,
  signal?: AbortSignal,
): Promise<SessionSummary> {
  return apiRequest<SessionSummary>(`/sessions/${sessionId}/summary`, {
    method: "GET",
    signal,
  });
}

export function retrySessionSummary(
  sessionId: string,
  signal?: AbortSignal,
): Promise<SessionSummary> {
  return apiRequest<SessionSummary>(`/sessions/${sessionId}/summary/retry`, {
    method: "POST",
    signal,
  });
}
