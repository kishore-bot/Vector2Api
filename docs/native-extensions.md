# Native C and C++ modules

A native module runs inside the server process. Invalid memory access, unhandled failures or calling the host after close can crash the server. Load libraries only from sources you trust.

The reference ABI is engine/abi/src/lib.rs. The C header is native/include/vector2.h. The C++23 wrapper in native/include/vector2.hpp catches exceptions from its check, open and synchronous start adapters. Wrap cancel, done, stopping, stopped, close and free with vector2::quiet, so that no exception leaves them. A module written in C++ without these adapters must let none pass: the server would end. Keep fallible work ahead of open's success notification.

The module exports v2_module, returning a static table. Match V2_VERSION and set the table size with sizeof. The engine borrows settings and arguments for the callback. A successful synchronous start writes one answer and returns V2_NOW. A deferred start returns V2_LATER and completes its ticket once through the host, including after cancellation. An answer's release callback may run on another thread. Give an answer only storage that remains valid until that callback.

The examples can be built on Linux from the repository root.

~~~sh
cc -std=c17 -fPIC -fvisibility=hidden -shared -I native/include \
  native/examples/hello_c/hello.c -o module.so
c++ -std=c++23 -fPIC -fvisibility=hidden -shared -I native/include \
  native/examples/hello_cpp/hello.cpp -o module.so
~~~

Build the examples separately. For the C example, install its module.so and module.toml under vector2/hello_c in the target environment. For the C++ example use vector2/hello_cpp. Set [modules] use to include the matching module name. The services are hello_c.say/1 and hello_cpp.say/1.

The v2-native-contract test compiles contract checks and both examples with the C and C++ compiler of the system (C17 and C++23; CC and CXX choose another one) and fails without them. It compares sizes, alignments, offsets, constants and names with the Rust contract, calls both examples and the functions of the host, and checks that exceptions stay inside.
