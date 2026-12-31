//! Known SHA-256 vectors for the length-framed topic-v1 and batch-v2 fixtures.
//! Each batch fixes its scope, approved state, scoring mode and candidate set size.

use skill_issue_domain::governor::AbstractCacheKey;

const PUSH: &str = "bound-v2:5:/repo|7:wt-main|5:codex|14:v1:root:4:push|1";

const TOPICS: &[((&str, &str), &str)] = &[
    (
        (
            "bound-v2:5:/repo|7:wt-main|5:codex|14:v1:root:4:ld-1|1",
            "optimize",
        ),
        "t1:0ecf7089e45d187c4c288490c8b2722c10ec91628d87fb983fcfc69d48605fa5",
    ),
    (
        (
            "bound-v2:5:/repo|7:wt-main|5:codex|14:v1:root:4:ld-1|1",
            "sql",
        ),
        "t1:5e6af093b4fb3e44be524fda92784c2da1e52f178eccc58be2e64db1d1ce5c6c",
    ),
    (
        (PUSH, "cached"),
        "t1:b29bbc999fdb574a4f975a0f79bb2ddf68fa336c02c7cfd2f1fc666591dc6018",
    ),
    (
        (PUSH, "changes"),
        "t1:4cfc21f349a38eab6e0197cd1a337a231d79ef1ddecf49ceecbdf329284fe45a",
    ),
    (
        (PUSH, "completely"),
        "t1:5632a15dfab205d6b370a007bc9c2241598df09b12f7df0f11de469376a48901",
    ),
    (
        (PUSH, "database"),
        "t1:6a6e30ea3f904f89ddcc47ccb0a3df0e8a9e5e5f535209b2f5cd7c16416d2539",
    ),
    (
        (PUSH, "description"),
        "t1:8bbab51184bf902d683551bfd55656223eb44d6553603ae6ed70e75e2322a5fb",
    ),
    (
        (PUSH, "different"),
        "t1:ba536479057f3f670658e2bcac011c257bd04dcd99c71f1356a58725fa4bba56",
    ),
    (
        (PUSH, "migrations"),
        "t1:9e3e1c7bd9918334577942f96de06cf6cd619970c1e82a713245ff51d4e45e61",
    ),
    (
        (PUSH, "ok"),
        "t1:b2d01356eb1d98f37a6e395ca64c08e7d75cb1c185c88a29a099da7c0bd1d8ce",
    ),
    (
        (PUSH, "optimize"),
        "t1:fd07bedf71034fff898f08057b657095e2f9f66379ba7a722a918548882fb97c",
    ),
    (
        (PUSH, "original"),
        "t1:662863247bd204bb06c8e931079e2379cc0f73de950365bc2d01a713abe4d6f1",
    ),
    (
        (PUSH, "other"),
        "t1:312166d0f648c6fc71fe18fc7e98ccbd301688586c20074bd10b10540f2dfc88",
    ),
    (
        (PUSH, "palettes"),
        "t1:ac33f80af70a74778f26892a186d03f902bf92c9383a8e7ffe190c410112f4b9",
    ),
    (
        (PUSH, "query"),
        "t1:b0191dd96dc8e37ee9eba72646d1a04200e258c695d010b8aedbc063f7110385",
    ),
    (
        (PUSH, "redesign"),
        "t1:8515da4b4ea4fd14e1d1497e297db1a7b073b05e094fbabff188ba84edc4d80d",
    ),
    (
        (PUSH, "refactor"),
        "t1:74b73239b1389666462209f0a0ec74b6fa5e0b91feea73bb21f76228f21bb574",
    ),
    (
        (PUSH, "rename"),
        "t1:8ab8c5640463e8e419151dc5073bbef821e370450f71a88e208480d13ce3fcce",
    ),
    (
        (PUSH, "review"),
        "t1:b1f9fab325e1be21a0cba572d4ee212374d6e9c138c68c477e546f30dd30a37d",
    ),
    (
        (PUSH, "schema"),
        "t1:538e1b7e8b19a298047ab74841d0ee21dc5280cd7b6999b528efde6bb16a23da",
    ),
    (
        (PUSH, "skill"),
        "t1:3f5f17deb22abc3da3bad61bac20c148d3e257387c80e304ca08e9f2542b1c57",
    ),
    (
        (PUSH, "sql"),
        "t1:526c9d0484acd60fbc837485d384cb72bb0c95c77df0fccb2d0094bbf50d92bb",
    ),
    (
        (PUSH, "task"),
        "t1:b00156f07bc281eee51fb5efb83627e9ce2336ee0715308765f00631751db631",
    ),
    (
        (PUSH, "topic"),
        "t1:5343753b73c233a9b7d72df2ed7c2092d1f0130b17d6662b2f08ee81af56311b",
    ),
    (
        (PUSH, "tune"),
        "t1:e13134bf62aa5a7d45bcadd78d69b6da26501f7a6406ed2ba375056992093945",
    ),
    (
        (PUSH, "typography"),
        "t1:a414905b9fce57a1e5ca43c76c0b34720b5dfa4f99c2da9bb864c8e8b6079829",
    ),
    (
        (PUSH, "write"),
        "t1:750d89abe1eefa1112e9258027a91531b79494f35fa60980105309ded0fb55a1",
    ),
];
type Batch<'a> = (&'a str, &'a str, &'a str, usize);
const BATCHES: &[(Batch<'_>, &str)] = &[
    (
        (PUSH, "choice", "CURRENT REQUEST:\nTune query", 1),
        "v2:901a7f6f0bdf69a1620dc2b94b17b7adfb17b0895de8453d221b428f84577eef",
    ),
    (
        (PUSH, "choice", "CURRENT REQUEST:\noptimize SQL", 1),
        "v2:75ad5efee6b68c1290c1d9af5d17d4df6a739fee55c460484edcd99e84331d1e",
    ),
    (
        (PUSH, "choice", "CURRENT REQUEST:\noptimize query", 1),
        "v2:08135ffb7e328302466c3c81a0017eeb84cb2878f1d0ad6b5aa479a06704444b",
    ),
    (
        (PUSH, "choice", "CURRENT REQUEST:\nskill description", 16),
        "v2:2738ea31fa91dc73f5f8dedec2219b956831b49d01666c9eb3ac5a4eb626accd",
    ),
    (
        (PUSH, "choice", "CURRENT REQUEST:\nskill description", 31),
        "v2:ea8663501aef7a6a43782eeb815c9aed401c4652a0b0e2b641458213e45aca0e",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nTune query", 1),
        "v2:32353a64553f090e59b3710e18f016adf705c1b351aee1dc42dee279c86294bb",
    ),
    (
        (
            PUSH,
            "noul",
            "CURRENT REQUEST:\nTune query\n\nREAD DOMAINS: lean",
            1,
        ),
        "v2:bbed5f52edb8c797c1b478a8ae9b8e1ec89b2098f127dc82539a9cad438fcb7a",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\ncached q", 1),
        "v2:08461c5d05b866a5d57e29b6a77244161c5c5502e7581ac78c1ed9b94f5407c8",
    ),
    (
        (
            PUSH,
            "noul",
            "CURRENT REQUEST:\ncompletely different query",
            1,
        ),
        "v2:67c6758ed84f7f54455e98c23bdda3c8cc80391f58c067ec108a6928f5a7a0b7",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nok", 1),
        "v2:b1e6ec9581aaad267eb82572e42f9578090470c4312fdc0cfd032094a8ee1491",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nok", 31),
        "v2:ca25b95c8b5d4e0ba1fa4d18d06732a444aa61d3e77ab1fa4cd90f9ffe84ff4d",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\noptimize SQL", 1),
        "v2:16b4a4e485ef1d8b91ba672ec273fa3a4e68a6045f2a3e907e691aa0fa231e46",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\noptimize query", 1),
        "v2:09bdbdea6e88a0817636966f1d142e61991e0ace163b51f95bdd61b87515004d",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\noriginal topic", 31),
        "v2:f1a040856ca78f7d39000efd0a850231573fb7611f610d1ae389685bce320c92",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nother task", 1),
        "v2:37948a47111b2aefa9de4fc32aa849b00b6ae0fe965192e122402a6f0e8bd1c2",
    ),
    (
        (
            PUSH,
            "noul",
            "CURRENT REQUEST:\nredesign typography palettes",
            31,
        ),
        "v2:121f6d15473e9c1ce8bc08a43c9c6b04bb7b1e2b05cb62c3363b4b99804e87c5",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nrefactor SQL schema", 1),
        "v2:4b32435a1b28877544294c107b214308124b036f651c7ef08df8ceb15b9ce4ad",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nrefactor SQL schema", 31),
        "v2:619bdcbff58f080bab885276e9b3976b535277817ea911962add9f9d3c96226a",
    ),
    (
        (
            PUSH,
            "noul",
            "CURRENT REQUEST:\nrename typography palettes",
            1,
        ),
        "v2:da8b027049f895762f84af9d3aece0c26f8d9bad1ff019c21b436a26eae1515f",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nreview changes", 64),
        "v2:60a375294301f5a1cfa2802c69fa6f1c0c04c13f864520f9f82d1a6f01aec06e",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nskill description", 16),
        "v2:a82c4905d9e8d646850d8d5a01a29a164cc1605e6361692e4e0c3841fb593a69",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nskill description", 31),
        "v2:a229d3cf42a1fbbc4ab916faf5de84f908c13766c998d91042ac5f0070a624f5",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nskill description", 65),
        "v2:8e47bd4362f288ec4976a1f1b9dc21c9b2157684dfff625f251fe7b4e5697d0a",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\ntune database query", 1),
        "v2:d076d1b1db30e4b5df7576c738eb7aea0f6672b6deca03e97f9140dff1951d3d",
    ),
    (
        (PUSH, "noul", "CURRENT REQUEST:\nwrite migrations", 1),
        "v2:d363e241a4d25e34c8211f12084a84f61afe245f5e4c1e76317f3cfa0b76d8c1",
    ),
    (
        (
            "bound-v2:5:/repo|7:wt-main|5:codex|16:v1:root:6:pull-2|1",
            "noul",
            "CURRENT REQUEST:\nrust file io",
            1,
        ),
        "v2:3d342b1534d650a980024a4a319b96bad99fb6efeac1ec18a9c1713b3b5475bc",
    ),
    (
        (
            "bound-v2:5:/repo|7:wt-main|5:codex|19:v1:root:9:auth-race|1",
            "noul",
            "CURRENT REQUEST:\nrust file io",
            1,
        ),
        "v2:15282156cc1c96ee1c1858bcb732886cdf4038dcf92882fa5f83329976697349",
    ),
    (
        (
            "bound-v2:5:/repo|7:wt-main|5:codex|24:v1:root:13:sentinel-rank|1",
            "choice",
            "CURRENT REQUEST:\nskill description",
            16,
        ),
        "v2:91edbaa8c36253ed7cb467d278de1728b962e4441c228e1aefb8c3deed84e834",
    ),
    (
        (
            "bound-v2:5:/repo|7:wt-main|5:codex|24:v1:root:13:sentinel-rank|1",
            "noul",
            "CURRENT REQUEST:\nskill description",
            16,
        ),
        "v2:934925b1315384f6df4e7cbcb3a9e0dbb957a40c6c92b0f688b5e0c420a8b10c",
    ),
    (
        ("unbound", "choice", "CURRENT REQUEST:\nskill 0", 16),
        "v2:925173efc01f47c28d303d3a994b513e642c6bcd0ca1cc89cdcc4a1f3fdcdb4c",
    ),
    (
        (
            "unbound",
            "choice",
            "CURRENT REQUEST:\nskill description",
            31,
        ),
        "v2:f3de76012a6e56a42a78ab092438597758e076286a5e2830e4d643058c2308e9",
    ),
    (
        ("unbound", "noul", "CURRENT REQUEST:\nSQL tuning", 1),
        "v2:9a6b439fba91c1112f66d36de221df355bbf90ebbee54169daa0e0b971e67771",
    ),
    (
        ("unbound", "noul", "CURRENT REQUEST:\nasync rust", 1),
        "v2:15a18445d0de7607bbf29e43180294643e3c5ab7b778ab932d660dfc08a4266e",
    ),
    (
        ("unbound", "noul", "CURRENT REQUEST:\nrust", 1),
        "v2:24384719c0fcef58e23e736490141927e511a60c2b01da7afe1d77c2f1cd6a37",
    ),
    (
        ("unbound", "noul", "CURRENT REQUEST:\nskill 0", 1),
        "v2:dc9d937fee1ad7b12b2a2dfe583b952093ad9cbec9e1e1b739490a052da3e8fa",
    ),
    (
        ("unbound", "noul", "CURRENT REQUEST:\nskill 0", 16),
        "v2:1432f7ce80cf74d4c6d5787dc11f1e1dfef251c435195d4c3e24927e4e24b58a",
    ),
    (
        ("unbound", "noul", "CURRENT REQUEST:\nskill description", 31),
        "v2:6489f690a7dd3a3564298f36c289baea4248e94ef13e79d64881dfe173cb3240",
    ),
];
pub(super) fn topic(scope: &str, token: &str) -> String {
    lookup(TOPICS, (scope, token))
}

pub(super) fn batch(key: &AbstractCacheKey) -> String {
    lookup(
        BATCHES,
        (
            &key.scope_digest,
            &key.mode,
            &key.rendered_state,
            key.ordered_candidates.len(),
        ),
    )
}

fn lookup<K: PartialEq + std::fmt::Debug>(vectors: &[(K, &str)], key: K) -> String {
    vectors
        .iter()
        .find(|(expected, _)| *expected == key)
        .map(|(_, value)| value.to_string())
        .unwrap_or_else(|| {
            panic!("Missing digest vector for {key:?}"); // test-panic: do not invent unknown digests
        })
}
