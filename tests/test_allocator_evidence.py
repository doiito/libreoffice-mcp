"""Allocator publication evidence must bind actual candidate inputs and results."""
import copy
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
import subprocess
from unittest.mock import patch

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'scripts'))
import verify_musl_allocator as ALLOC
import package_offline as PACKAGE


class AllocatorEvidenceTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name)
        for name in ['Cargo.lock','build.json',*ALLOC.CHECKERS,'stats.txt']:
            p=self.root/name;p.parent.mkdir(parents=True,exist_ok=True)
            p.write_text('mimalloc: unit validation fixture\nheap stats: peak\nreserved: 32.0 MiB\n' if name=='stats.txt' else name)
        self.build=self.root/'build.json';self.path=self.root/'allocator.json'
        self.artifact={'sha256':'a'*64,'installer':{'sha256':'b'*64}}
        probe=lambda sha:{'binary_sha256':sha,'allocator':'mimalloc','observed_mimalloc_stats':True,'stats_evidence':'stats.txt','stats_sha256':ALLOC.sha(self.root/'stats.txt')}
        measurements={}
        for allocator in ['system','mimalloc']:
            measurements[allocator]=[{'round':i,'workload':{'allocator':allocator,'completed_documents':4,'source_preserved':True,'input_sha256':'c'*64,'output_digest':'d'*64,'total_output_bytes':40,'elapsed_nanos':100},'usage':{'max_rss_kib':200}} for i in range(5)]
        self.record={'status':'passed','source_revision':'source','cargo_lock_sha256':ALLOC.sha(self.root/'Cargo.lock'),'build_report_sha256':ALLOC.sha(self.build),
            'checkers_sha256':{name:ALLOC.sha(self.root/name) for name in ALLOC.CHECKERS},
            'architectures':[{'architecture':arch,'application':probe('a'*64),'installer':probe('b'*64)} for arch in ALLOC.ARCHES],
            'native_comparison':{'rounds':5,'threads':2,'jobs_per_thread':2,'equal_document_results':True,'measurements':measurements,
                'medians':{a:{'elapsed_nanos':100,'max_rss_kib':200} for a in measurements}}}
        for target,value in [('ROOT',self.root),('verify_build',lambda *_:self.artifact),('source_revision',lambda:'source')]:
            context=patch.object(ALLOC,target,value);context.start();self.addCleanup(context.stop)
        self.write(self.record)

    def write(self,record):self.path.write_text(json.dumps(record))

    def test_candidate_staleness_mixed_binaries_and_lost_statistics_are_rejected(self):
        ALLOC.check_report(self.path,self.build,'x86_64')
        changes=[lambda r:r.update(status='running'),lambda r:r.update(source_revision='old'),
            lambda r:r.update(cargo_lock_sha256='old'),lambda r:r.update(build_report_sha256='old'),
            lambda r:r['checkers_sha256'].clear(),lambda r:r['architectures'].pop(),
            lambda r:r['architectures'][0]['application'].update(allocator='system'),
            lambda r:r['architectures'][0]['installer'].update(binary_sha256='c'*64),
            lambda r:r['architectures'][0]['application'].update(stats_sha256='d'*64)]
        for change in changes:
            with self.subTest(change=changes.index(change)):
                record=copy.deepcopy(self.record);change(record);self.write(record)
                with self.assertRaises(ValueError):ALLOC.check_report(self.path,self.build,'x86_64')
        self.write(self.record)
        (self.root/'stats.txt').write_text('mimalloc heap stats: reserved: 0\n')
        self.record['architectures'][0]['application']['stats_sha256']=ALLOC.sha(self.root/'stats.txt')
        self.write(self.record)
        with self.assertRaisesRegex(ValueError,'active allocations'):ALLOC.check_report(self.path,self.build,'x86_64')

    def test_comparison_must_preserve_document_results_complete_rounds_and_regression_limits(self):
        for kind in ['result','rounds','timing','rss']:
            record=copy.deepcopy(self.record)
            rounds=record['native_comparison']['measurements']['mimalloc']
            if kind=='result':rounds[0]['workload']['output_digest']='different'
            if kind=='rounds':rounds.pop()
            if kind=='timing':
                for row in rounds:row['workload']['elapsed_nanos']=200
                record['native_comparison']['medians']['mimalloc']['elapsed_nanos']=200
            if kind=='rss':
                for row in rounds:row['usage']['max_rss_kib']=100000
                record['native_comparison']['medians']['mimalloc']['max_rss_kib']=100000
            with self.subTest(kind=kind):
                self.write(record)
                with self.assertRaises(ValueError):ALLOC.check_report(self.path,self.build,'x86_64')

    def test_packager_rejects_allocator_evidence_before_collecting_or_publishing_payload(self):
        from types import SimpleNamespace
        args=SimpleNamespace(build_report=self.build,allocator_report=self.path)
        self.record['status']='failed';self.write(self.record)
        with patch.object(PACKAGE,'verify_build',return_value=self.artifact),patch.object(PACKAGE,'collect_notices',side_effect=AssertionError('must reject before packaging')):
            with self.assertRaisesRegex(ValueError,'stale'):PACKAGE.package(args,'x86_64')

    def test_previous_report_and_stats_are_archived_before_replacement(self):
        original_sha=ALLOC.sha(self.path)
        with patch.object(ALLOC,'DEFAULT_REPORT',self.path):
            ALLOC.preserve_prior_report()
            ALLOC.preserve_prior_report()
        archived=self.root/'history'/('report-'+original_sha[:16])/'result.json'
        record=json.loads(archived.read_text())
        self.assertEqual(record['archived_original_sha256'],original_sha)
        (self.root/'stats.txt').unlink()
        for row in record['architectures']:
            for label in ['application','installer']:
                saved=self.root/row[label]['stats_evidence']
                self.assertTrue(saved.is_file())
                self.assertEqual(ALLOC.sha(saved),row[label]['stats_sha256'])

    @unittest.skipUnless(hasattr(os,'wait4'),'per-child measurement requires wait4')
    def test_native_measurement_reaps_the_exact_child_and_rejects_failure_or_timeout(self):
        result,usage=ALLOC.measure([sys.executable,'-c','print("{\\\"result\\\":1}")'],self.root)
        self.assertEqual(result,{'result':1});self.assertGreater(usage['max_rss_kib'],0)
        with self.assertRaises(subprocess.CalledProcessError):
            ALLOC.measure([sys.executable,'-c','raise SystemExit(2)'],self.root)
        with self.assertRaises((subprocess.TimeoutExpired,subprocess.CalledProcessError)):
            ALLOC.measure([sys.executable,'-c','import time; time.sleep(60)'],self.root,timeout=0.01)


if __name__=='__main__':unittest.main()
