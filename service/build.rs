fn main() {
   #[cfg(feature = "hd-mic")]
   {
      println!("cargo:rerun-if-changed=src/airpods/hd_mic.c");
      let mut build = cc::Build::new();
      let libraries = [
         ("libpipewire-0.3", "0.3.50"),
         ("libavcodec", "59.37"),
         ("libavutil", "57.28"),
      ];
      for (name, min) in libraries {
         let lib = pkg_config::Config::new()
            .cargo_metadata(false)
            .atleast_version(min)
            .probe(name)
            .unwrap_or_else(|err| panic!("hd-mic requires {name} >= {min}: {err}"));
         build.includes(lib.include_paths);
      }
      build
         .flag_if_supported("-fno-strict-aliasing")
         .file("src/airpods/hd_mic.c")
         .compile("hd_mic");
      // GNU ld with --as-needed must see the static archive before its dependencies.
      for (name, _) in libraries {
         pkg_config::probe_library(name).unwrap();
      }
   }
}
