export declare const MAX_RAW_BYTES: number;
export declare const CHANNEL_FETCH: string;
export declare function isRawBody(payload: unknown, max?: number): boolean;
export declare function rfIsolationHook<T>(message: T): T;
