#!/usr/bin/env python3
"""Tests for tools/season_check.py on synthetic CSVs (no game data):

  python tools/test_season_check.py
"""
import csv, os, shutil, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import season_check  # noqa: E402


def write(path, rows, fields):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'w', encoding='utf-8', newline='') as f:
        w = csv.DictWriter(f, fields)
        w.writeheader()
        w.writerows(rows)


class Names(unittest.TestCase):
    def test_fold_drops_accents_case_and_punctuation(self):
        self.assertEqual(season_check.fold('Atlético de Madrid'), 'atleticodemadrid')
        self.assertEqual(season_check.fold("St. Mirren F.C."), 'stmirrenfc')

    def test_match_by_containment_and_aliases(self):
        self.assertTrue(season_check.match('hull', 'hullcity'))
        self.assertTrue(season_check.match('manutd', 'manchesterunited'))
        self.assertTrue(season_check.match('manchesterunited', 'manutd'))
        self.assertFalse(season_check.match('everton', 'liverpool'))

    def test_an_empty_name_matches_nothing(self):
        # '' is in every string: a club without letters or digits once matched every live club
        self.assertFalse(season_check.match('', 'arsenal'))
        self.assertFalse(season_check.match('arsenal', ''))


class Report(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp(prefix='season-check-')
        self.addCleanup(shutil.rmtree, self.d)
        # England's top tier is ids 0-19: base names, one moved record, one mod-only name
        base = [{'id': i, 'name_E': f'Club {chr(65 + i)}'} for i in range(20)]
        write(os.path.join(self.d, 'base', 'clubs.csv'), base, ['id', 'name_E'])
        mod = [{'id': 0, 'name_E': '', 'record_of': '5'}, {'id': 1, 'name_E': 'Brand New FC', 'record_of': ''}]
        write(os.path.join(self.d, 'mod', 'database', 'clubs.csv'), mod, ['id', 'name_E', 'record_of'])
        write(os.path.join(self.d, 'mod', 'database', 'cups.csv'),
              [{'cup': 'FA Cup', 'row': '1', 'winner_id': '2', 'winner_goals': '1', 'runner_up_id': '3', 'runner_up_goals': '0'},
               {'cup': 'FA Cup', 'row': '0', 'winner_id': '1', 'winner_goals': '2', 'runner_up_id': '', 'runner_up_goals': '1'}],
              ['cup', 'row', 'winner_id', 'winner_goals', 'runner_up_id', 'runner_up_goals'])
        self.squads = os.path.join(self.d, 'squads.csv')

    def run_check(self, live_gb1):
        write(self.squads, [{'comp': 'GB1', 'club': c} for c in live_gb1], ['comp', 'club'])
        return season_check.report(os.path.join(self.d, 'mod'), os.path.join(self.d, 'base'), self.squads)

    def mod_names(self):
        # id 0 takes record 5's name; id 1 its own; the rest their base names
        return ['Club F', 'Brand New FC'] + [f'Club {chr(65 + i)}' for i in range(2, 20)]

    def test_a_tier_that_agrees_is_ok(self):
        lines = self.run_check(self.mod_names())
        # ids 0 and 5 both carry record 5's name: the live side has 19 distinct clubs
        self.assertTrue(lines[0].startswith('OK   England GB1 ids 0-19 (20 slots, live 19)'), lines[0])

    def test_clubs_on_one_side_are_listed(self):
        live = self.mod_names()[:-1] + ['Somewhere United']
        line = self.run_check(live)[0]
        self.assertTrue(line.startswith('DIFF England GB1'), line)
        self.assertIn("only mod ['Club T'] | only live ['Somewhere United']", line)

    def test_tiers_without_live_data_say_so(self):
        lines = self.run_check(self.mod_names())
        self.assertEqual(lines[1], '--   England GB2 ids 20-43: no live data')
        # every tier of the eight nations gets a line, then the cups
        self.assertEqual(sum(sum(t) for _, t, _ in season_check.SIZES), 445)
        self.assertEqual(len([l for l in lines if ' ids ' in l]), sum(len(t) for _, t, _ in season_check.SIZES))

    def test_cups_latest_final_first_with_names(self):
        cup = self.run_check(self.mod_names())[-1]
        self.assertEqual(cup, 'FA Cup          r0 Brand New FC 2-1 - | r1 Club C 1-0 Club D')


if __name__ == '__main__':
    unittest.main()
