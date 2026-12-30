// Native cancellation advances a process-wide generation, but its IPC reply
// does not mean a blocking worker has released its socket. Survive remounts.
export class PeerSession {
  private transfer?: Promise<unknown>;
  private draining?: Promise<boolean>;

  get stopping() { return !!this.draining; }

  start<T>(send: () => Promise<T>): Promise<T> {
    if (this.transfer || this.draining) throw new Error('Peer session still active');
    const pending = send().finally(() => { this.transfer = undefined; });
    this.transfer = pending;
    return pending;
  }

  stop(cancel: () => Promise<unknown>): Promise<boolean> {
    if (this.draining) return this.draining;
    const request = Promise.resolve().then(cancel);
    this.draining = Promise.allSettled([request, this.transfer]).then(([ack]) => {
      this.draining = undefined;
      return ack.status === 'fulfilled';
    });
    return this.draining;
  }
}
