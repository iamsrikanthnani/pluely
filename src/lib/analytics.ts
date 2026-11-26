// Telemetry removed in this fork: nothing is sent anywhere. Kept as no-ops so call sites compile.
export const ANALYTICS_EVENTS = {
  APP_STARTED: "app_started",
  GET_LICENSE: "get_license",
} as const;

export const captureEvent = async (_eventName: string, _properties?: Record<string, any>) => {};

export const trackAppStart = async (_appVersion: string, _instanceId: string) => {};
