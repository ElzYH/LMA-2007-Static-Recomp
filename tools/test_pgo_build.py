#!/usr/bin/env python3
"""Tests for tools/pgo_build.py's training plan and its profile check (no cargo, no game files):

  python tools/test_pgo_build.py
"""
import contextlib, io, os, shutil, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import pgo_build  # noqa: E402


class MissingStates(unittest.TestCase):
    def test_cases_whose_state_is_gone_are_skipped_and_named(self):
        d = tempfile.mkdtemp()
        try:
            open(os.path.join(d, 'here.state'), 'w').close()
            cases = [{'state': 'here.state'}, {'state': os.path.join(d, 'gone.state')}, {'state': 'nope.state'}]
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                kept = pgo_build.present(cases, d, 'frames')
            self.assertEqual(kept, [{'state': 'here.state'}])
            self.assertIn('gone.state', out.getvalue())
            self.assertIn('nope.state', out.getvalue())
        finally:
            shutil.rmtree(d)


class TrainingFeatures(unittest.TestCase):
    def test_macos_trains_without_ffmpeg(self):
        self.assertEqual(pgo_build.training_features('lma-app/xma-ffmpeg', 'Darwin'), '')
        self.assertEqual(pgo_build.training_features('a,lma-app/xma-ffmpeg,b', 'Darwin'), 'a,b')

    def test_other_systems_and_other_features_are_kept(self):
        self.assertEqual(pgo_build.training_features('lma-app/xma-ffmpeg', 'Windows'), 'lma-app/xma-ffmpeg')
        self.assertEqual(pgo_build.training_features('a,b', 'Darwin'), 'a,b')
        self.assertEqual(pgo_build.training_features('', 'Darwin'), '')


class Runs(unittest.TestCase):
    cfg = {'fingerprints': [{'state': 's1.state', 'end': 123}, {'state': 's2.state', 'end': 456, 'input': '10:4000:8'}]}

    def test_fingerprint_cases_run_headless_and_deterministic_to_their_end(self):
        runs = pgo_build.fingerprint_runs(self.cfg, 'states', 'x.xex', 'cli')
        self.assertEqual([r[0] for r in runs], [['cli', 'run', 'x.xex', '123'], ['cli', 'run', 'x.xex', '456']])
        for _, e in runs:
            self.assertEqual((e['LMA_DETERMINISTIC'], e['LMA_NORENDER'], e['LMA_REGS']), ('1', '1', '0'))
        self.assertEqual(runs[0][1]['LMA_LOAD'], os.path.join('states', 's1.state'))
        self.assertNotIn('LMA_INPUT', runs[0][1])
        self.assertEqual(runs[1][1]['LMA_INPUT'], '10:4000:8')
        self.assertEqual(pgo_build.fingerprint_runs({}, 'states', 'x.xex', 'cli'), [])

    def test_frames_cases_render_past_the_state_clock(self):
        cmd, e = pgo_build.frames_run({'state': 'f.state'}, 'states', 'x.xex', 'cli', 1000, '')
        self.assertEqual(cmd, ['cli', 'run', 'x.xex', str(1000 + 7_000_000_000)])
        self.assertEqual((e['LMA_BACKEND'], e['LMA_RENDER_EVERY'], e['LMA_DETERMINISTIC']), ('wgpu', '1', '1'))
        self.assertNotIn('LMA_NORENDER', e)
        self.assertNotIn('LMA_AUDIO', e)
        cmd, e = pgo_build.frames_run({'state': 'f.state', 'run': 5}, 'states', 'x.xex', 'cli', 1000, 'lma-app/xma-ffmpeg')
        self.assertEqual(cmd[-1], '1005')
        self.assertEqual(e['LMA_AUDIO'], '1')

    def test_state_clock_reads_the_instruction_count(self):
        self.assertEqual(pgo_build.state_clock('loaded s.state\nexit: Limit at 52345678901 instructions\n'), 52345678901)


class Profiles(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.d)

    def make(self, *names):
        for n in names:
            open(os.path.join(self.d, n), 'w').write(n)

    def check(self, live, bad=()):
        with contextlib.redirect_stdout(io.StringIO()):
            return pgo_build.keep_good_profiles(self.d, lambda f: os.path.basename(f) not in bad, live)

    def test_corrupt_profiles_are_removed_and_the_rest_kept(self):
        self.make('a.profraw', 'b.profraw', 'c.profraw', 'notes.txt')
        self.assertEqual(self.check(live=False, bad={'b.profraw'}), 2)
        self.assertEqual(sorted(os.listdir(self.d)), ['a.profraw', 'c.profraw', 'notes.txt'])

    def test_no_usable_profile_stops_the_build(self):
        self.make('a.profraw')
        with self.assertRaises(SystemExit) as e:
            self.check(live=False, bad={'a.profraw'})
        self.assertIn('no usable profile', str(e.exception))

    def test_live_cases_need_lma_apps_profile_too(self):
        self.make('cli.profraw')
        self.assertEqual(self.check(live=False), 1)
        with self.assertRaises(SystemExit) as e:
            self.check(live=[{'state': 'x'}])
        self.assertIn('live lma-app runs wrote no profile', str(e.exception))
        self.make('app.profraw')
        self.assertEqual(self.check(live=[{'state': 'x'}]), 2)


if __name__ == '__main__':
    unittest.main()
