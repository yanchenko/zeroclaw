import unittest
from live_inventory import REPO, collect, next_page, pages
P="/repos/"+REPO+"/pulls"
def pr(n=1,sha="a"*40,count=1):
    x={"number":n,"head":{"sha":sha},"base":{"sha":"b"*40,"ref":"master","repo":{"full_name":REPO,"id":5}},"state":"open","title":"draft"}
    if count is not None: x["changed_files"]=count
    return x
class Inventory(unittest.TestCase):
    def test_exact_with_rename(self):
        def f(path,params):
            return ([pr()],"") if path==P else ([{"filename":"new.rs","previous_filename":"old.rs","status":"renamed"}],"")
        x=collect(f); self.assertTrue(x["complete"]); self.assertEqual(x["prs"][0]["paths"],["new.rs","old.rs"])
    def test_name_not_count_when_metadata_absent(self):
        def f(path,params): return ([pr(count=None)],"") if path==P else ([{"filename":"a.rs"}],"")
        self.assertFalse(collect(f)["prs"][0]["count_verified"])
    def test_head_changes(self):
        n=0
        def f(path,params):
            nonlocal n
            if path==P:
                n+=1; return ([pr(sha=("a" if n==1 else "c")*40)],"")
            return ([{"filename":"a.rs"}],"")
        with self.assertRaises(ValueError): collect(f)
    def test_changed_file_count(self):
        with self.assertRaises(ValueError): collect(lambda p,q: ([pr(count=2)],"") if p==P else ([{"filename":"a.rs"}],""))
    def test_pagination_host_pin(self):
        with self.assertRaises(ValueError): next_page('<https://malicious.example'+P+'?page=2&per_page=100>; rel="next"',P,{"per_page":100},1,5)
    def test_pagination_fixed_paths(self):
        self.assertEqual(next_page('<https://api.github.com/repositories/5/pulls/1/files?per_page=100&page=2>; rel="next"',P+"/1/files",{"per_page":100},1,5),2)
        with self.assertRaises(ValueError): next_page('<https://api.github.com/repositories/6/pulls/1/files?per_page=100&page=2>; rel="next"',P+"/1/files",{"per_page":100},1,5)
    def test_complete_two_pages(self):
        def f(path,params):
            return ([1,2],'<https://api.github.com'+P+'/1/files?per_page=100&page=2>; rel="next"') if params["page"]==1 else ([3],"")
        self.assertEqual(pages(f,P+"/1/files",{"per_page":100},500,5),[1,2,3])
    def test_cap_with_next(self):
        def f(path,params):
            return ([1,2],'<https://api.github.com'+P+'/1/files?per_page=100&page=2>; rel="next"')
        with self.assertRaises(ValueError): pages(f,P+"/1/files",{"per_page":100},2,5)
    def test_rename_without_previous(self):
        with self.assertRaises(ValueError): collect(lambda p,q: ([pr()],"") if p==P else ([{"filename":"new.rs","status":"renamed"}],""))
    def test_incomplete_http_propagates(self):
        def f(path,params):
            if path==P:return ([pr()],"")
            raise OSError("request failed")
        with self.assertRaises(OSError): collect(f)
if __name__ == "__main__": unittest.main()
