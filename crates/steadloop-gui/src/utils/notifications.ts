import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";
import type { BlockedReason, TaskRecord } from "../types/steadloop";

export const NOTIFICATIONS_ENABLED_KEY = "steadloop.notifications.enabled";

const AUTO_OR_MANUAL_NON_ALERT_REASONS = new Set<BlockedReason>([
  "manual_pause",
  "cooldown_waiting",
  "no_available_provider",
]);

export function isNotificationsEnabled(): boolean {
  try {
    return localStorage.getItem(NOTIFICATIONS_ENABLED_KEY) === "true";
  } catch {
    return false;
  }
}

export function setNotificationsEnabled(enabled: boolean): void {
  try {
    localStorage.setItem(NOTIFICATIONS_ENABLED_KEY, String(enabled));
  } catch {
    // Ignore storage errors
  }
}

export async function requestNotificationPermissionIfNeeded(): Promise<boolean> {
  try {
    let granted = await isPermissionGranted();
    if (!granted) {
      const permission = await requestPermission();
      granted = permission === "granted";
    }
    return granted;
  } catch {
    return false;
  }
}

function shouldNotifyTransition(
  prev: TaskRecord | undefined,
  next: TaskRecord,
): boolean {
  // Never notify on initial snapshot hydration (prev undefined) or same-state updates
  if (!prev || prev.state === next.state) return false;

  if (next.state === "REVIEW_REQUIRED" || next.state === "FAILED") {
    return true;
  }

  if (next.state === "BLOCKED") {
    if (
      next.blocked_reason &&
      AUTO_OR_MANUAL_NON_ALERT_REASONS.has(next.blocked_reason)
    ) {
      return false;
    }
    return true;
  }

  return false;
}

function formatNotificationContent(task: TaskRecord): {
  title: string;
  body: string;
} {
  if (task.state === "REVIEW_REQUIRED") {
    return {
      title: `Ready for Review: ${task.title}`,
      body: task.last_error
        ? `Check before approving: ${task.last_error}`
        : task.branch_name
          ? `Branch ${task.branch_name} is awaiting your review.`
          : "Task finished and is awaiting your review.",
    };
  }
  if (task.state === "FAILED") {
    return {
      title: `Task Failed: ${task.title}`,
      body: task.last_error || "Task execution failed.",
    };
  }
  return {
    title: `Task Blocked: ${task.title}`,
    body:
      task.last_error ||
      (task.blocked_reason
        ? `Blocked (${task.blocked_reason.replace(/_/g, " ")})`
        : "Task requires your attention."),
  };
}

export async function maybeNotifyTaskTransition(
  prev: TaskRecord | undefined,
  next: TaskRecord,
): Promise<void> {
  if (!isNotificationsEnabled()) return;
  if (!document.hidden && document.hasFocus()) return;
  if (!shouldNotifyTransition(prev, next)) return;

  try {
    const granted = await isPermissionGranted();
    if (!granted) return;
    const { title, body } = formatNotificationContent(next);
    sendNotification({ title, body });
  } catch {
    // Non-fatal if notification plugin is unavailable
  }
}
