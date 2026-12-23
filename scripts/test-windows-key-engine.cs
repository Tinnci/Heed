using System;
using System.Collections.Generic;
using Heed.Keyboard;

// No user32 imports or actual process/window observation in this suite.
public sealed class FakeKeys : Boundary {
    public long Now;
    public long Milliseconds { get { return Now; } }
    public int Observations;
    public readonly List<int> Scanned = new List<int>();
    public readonly List<Stroke[]> Batches = new List<Stroke[]>();
    public Action<Observation, int> OnObserve;
    public Action<int> OnScan;
    public Func<int, bool> Held = k => false;
    public Func<Stroke[], int, Receipt> OnSend = (batch, call) => new Receipt((uint)batch.Length, 0);
    public Observation Observe() {
        var o = new Observation { Marker = true, Alive = true, WindowValid = true, InputDesktop = true,
            Path = @"C:\HeedOwned\heed-desktop.exe", Pid = 123, Owner = 123, CreatedTicks = 100, Window = 456, Foreground = 456 };
        Observations++;
        if (OnObserve != null) OnObserve(o, Observations);
        return o;
    }
    public bool IsDown(int key) {
        Scanned.Add(key);
        if (OnScan != null) OnScan(key);
        return Held(key);
    }
    public Receipt Send(Stroke[] batch) {
        Batches.Add((Stroke[])batch.Clone());
        return OnSend(batch, Batches.Count);
    }
}
public static class KeyEngineTests {
    static Target Target() { return new Target { Root = @"C:\HeedOwned", Path = @"C:\HeedOwned\heed-desktop.exe",
        Pid = 123, CreatedTicks = 100, ExclusiveDisposableSession = true }; }
    static void Check(bool value, string message) { if (!value) throw new Exception(message); }
    static void SameBatch(Stroke[] actual, params int[] signedKeys) {
        Check(actual.Length == signedKeys.Length, "batch length");
        for (int i = 0; i < actual.Length; i++)
            Check(actual[i].Key == Math.Abs(signedKeys[i]) && actual[i].Up == (signedKeys[i] < 0), "batch item " + i);
    }
    static Result Rejected(FakeKeys fake, Target target, string key, string error) {
        Result result = Engine.Run(target, key, fake);
        Check(!result.Passed && result.Error.Contains(error), "expected rejection: " + error + "; actual: " + result.Error);
        Check(fake.Batches.Count == 0 && result.Calls == 0, "precheck must never call SendInput, even for release");
        return result;
    }
    static void Counts(string key, int code, int sent) {
        var fake = new FakeKeys();
        fake.OnSend = (batch, call) => new Receipt((uint)(call == 1 ? sent : batch.Length), call == 1 && sent == 0 ? 5 : 0);
        Result r = Engine.Run(Target(), key, fake);
        int size = key == "ShiftTab" ? 4 : 2;
        Check(r.Requested == size && r.Sent == sent && r.Passed == (sent == size), "send result");
        Check(r.StateKnown && r.Before != null && r.After != null, "known balanced state + observations");
        Check(fake.Scanned.Count == 254, "all virtual keys queried");
        for (int i = 0; i < 254; i++) Check(fake.Scanned[i] == i + 1, "key range");
        if (size == 4) SameBatch(fake.Batches[0], 16, 9, -9, -16);
        else SameBatch(fake.Batches[0], code, -code);
        if (sent == 0 || sent == size) {
            Check(fake.Batches.Count == 1 && r.ReleaseRequested == 0 && r.Released == null, "zero/full must never release");
        } else {
            Check(fake.Batches.Count == 2 && r.BeforeRelease != null && r.AfterRelease != null, "single guarded cleanup");
            if (size == 2) SameBatch(fake.Batches[1], -code);
            else if (sent == 2) SameBatch(fake.Batches[1], -9, -16);
            else SameBatch(fake.Batches[1], -16);
            Check(r.ReleaseRequested == fake.Batches[1].Length && r.Released == r.ReleaseRequested, "cleanup count");
        }
        Check(r.Calls == fake.Batches.Count, "reported calls");
    }
    public static string[] Run() {
        var passed = new List<string>();
        Action<string, Action> test = (name, body) => { body(); passed.Add(name); };
        foreach (string key in new [] { "Tab", "Enter", "Escape", "ShiftTab" }) {
            int code = key == "Enter" ? 13 : key == "Escape" ? 27 : 9;
            for (int count = 0; count <= (key == "ShiftTab" ? 4 : 2); count++) {
                int sent = count;
                test(key + " count " + sent, () => Counts(key, code, sent));
            }
        }
        test("unsupported request", () => Rejected(new FakeKeys(), Target(), "Delete", "Unsupported"));
        test("isolation assertion absent", () => { var t = Target(); t.ExclusiveDisposableSession = false; Rejected(new FakeKeys(), t, "Tab", "Exclusive disposable"); });
        test("relative root", () => { var t = Target(); t.Root = "relative"; Rejected(new FakeKeys(), t, "Tab", "Absolute owned"); });
        test("drive-relative and root-relative roots", () => {
            foreach (string root in new [] { @"C:", @"C:HeedOwned", @"\HeedOwned", @"C:\other\..\HeedOwned" }) {
                var t = Target(); t.Root = root;
                Rejected(new FakeKeys(), t, "Tab", "absolute owned root");
            }
        });
        test("wrong root", () => { var t = Target(); t.Root = @"C:\another"; Rejected(new FakeKeys(), t, "Tab", "Unexpected executable"); });
        test("wrong expected path", () => { var t = Target(); t.Path = @"C:\HeedOwned\other.exe"; Rejected(new FakeKeys(), t, "Tab", "Unexpected executable"); });
        test("invalid expected pid", () => { var t = Target(); t.Pid = 0; Rejected(new FakeKeys(), t, "Tab", "Invalid process"); });
        var invalid = new Dictionary<string, Action<Observation>> {
            { "missing marker", o => o.Marker = false }, { "dead process", o => o.Alive = false },
            { "foreign pid", o => o.Pid = 124 }, { "changed executable", o => o.Path = @"C:\other.exe" },
            { "changed creation time", o => o.CreatedTicks++ }, { "dead window", o => o.WindowValid = false },
            { "no window", o => o.Window = 0 }, { "wrong owner", o => o.Owner++ },
            { "nonforeground", o => o.Foreground++ }, { "inaccessible desktop", o => o.InputDesktop = false }
        };
        foreach (var pair in invalid) {
            var mutation = pair.Value;
            test("guard " + pair.Key, () => {
                var f = new FakeKeys { OnObserve = (o, i) => mutation(o) };
                Result r = Engine.Run(Target(), "Tab", f);
                Check(!r.Passed && r.Stage == "precheck" && f.Batches.Count == 0 && r.Calls == 0, "zero-input guard");
            });
            test("race before send " + pair.Key, () => {
                var f = new FakeKeys { OnObserve = (o, i) => { if (i == 2) mutation(o); } };
                Result r = Engine.Run(Target(), "Tab", f);
                Check(!r.Passed && r.Stage == "before-send" && f.Batches.Count == 0, "last observation guard");
            });
            test("race after partial send " + pair.Key, () => {
                var f = new FakeKeys { OnObserve = (o, i) => { if (i == 3) mutation(o); }, OnSend = (b, i) => new Receipt(1, 0) };
                Result r = Engine.Run(Target(), "ShiftTab", f);
                Check(!r.Passed && !r.StateKnown && r.Stage == "after-send" && f.Batches.Count == 1, "must not send cleanup into changed target");
            });
        }
        test("window replaced with same owner", () => {
            var f = new FakeKeys { OnObserve = (o, i) => { if (i == 2) { o.Window++; o.Foreground++; } } };
            Rejected(f, Target(), "Tab", "window unavailable or changed");
        });
        test("every held keyboard or mouse button rejects without input", () => {
            for (int held = 1; held <= 254; held++) {
                int vk = held;
                var f = new FakeKeys { Held = k => k == vk };
                Result r = Rejected(f, Target(), "ShiftTab", "External input is held");
                Check(r.Stage == "held-state", "held-state stage");
            }
        });
        test("pre-call exception", () => {
            var f = new FakeKeys { OnObserve = (o, i) => { throw new Exception("probe failure"); } };
            Rejected(f, Target(), "Tab", "probe failure");
        });
        test("held-state read exception", () => {
            var f = new FakeKeys { OnScan = k => { throw new Exception("state failure"); } };
            Rejected(f, Target(), "Tab", "state failure");
        });
        test("pre-call deadline", () => {
            var f = new FakeKeys(); f.OnScan = k => f.Now = 2000;
            Rejected(f, Target(), "Tab", "deadline");
        });
        test("send exception is unknown without speculative release", () => {
            var f = new FakeKeys { OnSend = (b, i) => { throw new Exception("send failed"); } };
            Result r = Engine.Run(Target(), "ShiftTab", f);
            Check(!r.Passed && !r.StateKnown && r.Sent == null && f.Batches.Count == 1, "unknown input result");
        });
        test("send timeout is unknown without retry", () => {
            var f = new FakeKeys { OnSend = (b, i) => { throw new TimeoutException("timeout"); } };
            Result r = Engine.Run(Target(), "ShiftTab", f);
            Check(!r.Passed && !r.StateKnown && r.Stage == "send" && f.Batches.Count == 1, "timeout");
        });
        test("late full send fails without replay", () => {
            var f = new FakeKeys(); f.OnSend = (b, i) => { f.Now = 2000; return new Receipt((uint)b.Length, 0); };
            Result r = Engine.Run(Target(), "Tab", f);
            Check(!r.Passed && r.StateKnown && r.Stage == "after-send" && f.Batches.Count == 1, "late full send");
        });
        test("late partial send stops unknown without release", () => {
            var f = new FakeKeys(); f.OnSend = (b, i) => { f.Now = 2000; return new Receipt(1, 0); };
            Result r = Engine.Run(Target(), "ShiftTab", f);
            Check(!r.Passed && !r.StateKnown && r.Stage == "after-send" && f.Batches.Count == 1, "late partial send");
        });
        test("post full-send foreground race still fails", () => {
            var f = new FakeKeys { OnObserve = (o, i) => { if (i == 3) o.Foreground++; } };
            Result r = Engine.Run(Target(), "Tab", f);
            Check(!r.Passed && r.StateKnown && r.Stage == "after-send" && f.Batches.Count == 1, "foreground race");
        });
        test("release failures never retry", () => {
            foreach (uint release in new uint[] { 0, 1, 3 }) {
                var f = new FakeKeys { OnSend = (b, i) => new Receipt(i == 1 ? 2u : release, 5) };
                Result r = Engine.Run(Target(), "ShiftTab", f);
                Check(!r.Passed && !r.StateKnown && r.ReleaseRequested == 2 && r.Released == release && r.ReleaseError == 5 && f.Batches.Count == 2, "release failure");
            }
        });
        test("release exception records unknown", () => {
            var f = new FakeKeys { OnSend = (b, i) => { if (i == 2) throw new Exception("release failed"); return new Receipt(1, 0); } };
            Result r = Engine.Run(Target(), "Tab", f);
            Check(!r.Passed && !r.StateKnown && r.Stage == "release" && r.Released == null && f.Batches.Count == 2, "release exception");
        });
        test("release deadline fails after bounded cleanup", () => {
            var f = new FakeKeys(); f.OnSend = (b, i) => { if (i == 2) f.Now = 2000; return new Receipt(1, 0); };
            Result r = Engine.Run(Target(), "Tab", f);
            Check(!r.Passed && r.StateKnown && r.Stage == "after-release" && f.Batches.Count == 2, "late release");
        });
        test("foreground change immediately before release", () => {
            var f = new FakeKeys { OnSend = (b, i) => new Receipt(1, 0), OnObserve = (o, i) => { if (i == 4) o.Foreground++; } };
            Result r = Engine.Run(Target(), "ShiftTab", f);
            Check(!r.Passed && !r.StateKnown && r.Stage == "before-release" && f.Batches.Count == 1, "pre-release race");
        });
        test("foreground change after release", () => {
            var f = new FakeKeys { OnSend = (b, i) => new Receipt(1, 0), OnObserve = (o, i) => { if (i == 5) o.Foreground++; } };
            Result r = Engine.Run(Target(), "Tab", f);
            Check(!r.Passed && r.StateKnown && r.Stage == "after-release" && f.Batches.Count == 2, "post-release race");
        });
        test("impossible send receipt", () => {
            var f = new FakeKeys { OnSend = (b, i) => new Receipt(5, 0) };
            Result r = Engine.Run(Target(), "ShiftTab", f);
            Check(!r.Passed && !r.StateKnown && f.Batches.Count == 1, "invalid count");
        });
        return passed.ToArray();
    }
}
