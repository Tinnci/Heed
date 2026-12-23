// The production algorithm and no-input tests share this boundary.
using System;
using System.Collections.Generic;
using System.IO;

namespace Heed.Keyboard {
    public sealed class Target {
        public string Root, Path;
        public int Pid;
        public long CreatedTicks;
        // An operator assertion is a prerequisite, not proof of session isolation.
        public bool ExclusiveDisposableSession;
    }
    public sealed class Observation {
        public bool Marker, Alive, WindowValid, InputDesktop;
        public string Path;
        public int Pid, Owner;
        public long CreatedTicks, Window, Foreground;
    }
    public struct Stroke {
        public ushort Key;
        public bool Up;
        public Stroke(ushort key, bool up) { Key = key; Up = up; }
    }
    public sealed class Receipt {
        public uint Count;
        public int Error;
        public Receipt(uint count, int error) { Count = count; Error = error; }
    }
    public interface Boundary {
        long Milliseconds { get; }
        Observation Observe();
        bool IsDown(int key);
        Receipt Send(Stroke[] batch);
    }
    public sealed class Result {
        public string Method = "SendInput", Key, Stage, Error;
        public bool Passed, StateKnown = true;
        public int Requested, Calls, ReleaseRequested;
        public uint? Sent, Released;
        public int? Win32Error, ReleaseError;
        public Observation Before, After, BeforeRelease, AfterRelease;
    }
    public static class Engine {
        // No arbitrary VK/chord/repeat interface is exposed by Run.
        static Stroke[] Batch(string key) {
            ushort code;
            switch (key) {
                case "Tab": code = 9; break;
                case "ShiftTab": return new Stroke[] { new Stroke(16, false), new Stroke(9, false), new Stroke(9, true), new Stroke(16, true) };
                case "Enter": code = 13; break;
                case "Escape": code = 27; break;
                default: throw new InvalidOperationException("Unsupported key");
            }
            return new Stroke[] { new Stroke(code, false), new Stroke(code, true) };
        }
        static void Require(bool value, string error) {
            if (!value) throw new InvalidOperationException(error);
        }
        static void CheckTarget(Target target) {
            Require(target.ExclusiveDisposableSession, "Exclusive disposable session required");
            Require(!String.IsNullOrEmpty(target.Root) && System.IO.Path.IsPathRooted(target.Root), "Absolute owned root required");
            string root = System.IO.Path.GetFullPath(target.Root);
            Require(System.IO.Path.GetPathRoot(target.Root).Length > 2 &&
                String.Equals(root.TrimEnd('\\'), target.Root.TrimEnd('\\'), StringComparison.OrdinalIgnoreCase), "Canonical absolute owned root required");
            string expected = System.IO.Path.Combine(root, "heed-desktop.exe");
            Require(String.Equals(target.Path, expected, StringComparison.OrdinalIgnoreCase), "Unexpected executable path");
            Require(target.Pid > 0 && target.CreatedTicks > 0, "Invalid process identity");
        }
        static void Check(Observation o, Target target, long window) {
            Require(o != null, "Missing process observation");
            Require(o.Marker, "Owned root marker missing");
            Require(o.Alive && o.Pid == target.Pid, "Owned process unavailable");
            Require(String.Equals(o.Path, target.Path, StringComparison.OrdinalIgnoreCase), "Desktop path changed");
            Require(o.CreatedTicks == target.CreatedTicks, "Desktop creation time changed");
            Require(o.WindowValid && o.Window != 0 && (window == 0 || o.Window == window), "Owned desktop window unavailable or changed");
            Require(o.Owner == target.Pid, "Window owner changed");
            Require(o.Foreground == o.Window, "Owned window is not foreground");
            Require(o.InputDesktop, "Input desktop state unavailable");
        }
        static void Deadline(Boundary boundary, long end) {
            if (boundary.Milliseconds >= end) throw new TimeoutException("Native key deadline exceeded");
        }
        // SendInput inserts a prefix in array order. Balance that prefix only;
        // reverse down order (Tab before Shift). Count=0 produces no cleanup call.
        static Stroke[] Outstanding(Stroke[] batch, uint sent) {
            var down = new List<ushort>();
            for (int i = 0; i < sent; i++) {
                if (batch[i].Up) down.Remove(batch[i].Key);
                else down.Add(batch[i].Key);
            }
            down.Reverse();
            return down.ConvertAll(k => new Stroke(k, true)).ToArray();
        }
        public static Result Run(Target target, string key, Boundary boundary) {
            var result = new Result { Key = key, Stage = "request" };
            bool inCall = false;
            try {
                Stroke[] batch = Batch(key);
                result.Requested = batch.Length;
                CheckTarget(target);
                long end = checked(boundary.Milliseconds + 2000);
                result.Stage = "precheck";
                Observation first = boundary.Observe();
                Check(first, target, 0);
                Deadline(boundary, end);
                result.Stage = "held-state";
                // VK 1..254 includes keyboard keys and mouse buttons; ignore
                // the low history bit. Never retain or log which key is down.
                for (int vk = 1; vk <= 254; vk++) {
                    Require(!boundary.IsDown(vk), "External input is held");
                    Deadline(boundary, end);
                }
                result.Stage = "before-send";
                result.Before = boundary.Observe();
                Check(result.Before, target, first.Window);
                Deadline(boundary, end);
                result.Stage = "send";
                result.Calls++;
                inCall = true;
                Receipt sent = boundary.Send(batch);
                inCall = false;
                Require(sent != null, "Missing SendInput receipt");
                result.Sent = sent.Count;
                result.Win32Error = sent.Error;
                if (sent.Count > batch.Length) {
                    result.StateKnown = false;
                    throw new InvalidOperationException("Invalid SendInput count");
                }
                // Read immediately after every returned call, even on failure.
                result.Stage = "after-send";
                result.StateKnown = sent.Count == 0 || sent.Count == batch.Length;
                result.After = boundary.Observe();
                Check(result.After, target, first.Window);
                Deadline(boundary, end);
                if (sent.Count != batch.Length) {
                    Stroke[] release = Outstanding(batch, sent.Count);
                    result.ReleaseRequested = release.Length;
                    if (release.Length > 0) {
                        result.Stage = "before-release";
                        result.BeforeRelease = boundary.Observe();
                        Check(result.BeforeRelease, target, first.Window);
                        Deadline(boundary, end);
                        result.Stage = "release";
                        result.Calls++;
                        inCall = true;
                        Receipt released = boundary.Send(release);
                        inCall = false;
                        Require(released != null, "Missing release receipt");
                        result.Released = released.Count;
                        result.ReleaseError = released.Error;
                        result.StateKnown = released.Count == release.Length;
                        result.Stage = "after-release";
                        result.AfterRelease = boundary.Observe();
                        Check(result.AfterRelease, target, first.Window);
                        Deadline(boundary, end);
                        Require(result.StateKnown, "Release incomplete");
                    }
                    throw new InvalidOperationException("Partial SendInput");
                }
                result.Stage = "complete";
                result.Passed = true;
            } catch (Exception error) {
                // Unknown insertion count cannot justify speculative key-ups.
                if (inCall || (result.Calls > 0 && result.Sent == null)) result.StateKnown = false;
                result.Error = error.Message;
            }
            return result;
        }
    }
}
