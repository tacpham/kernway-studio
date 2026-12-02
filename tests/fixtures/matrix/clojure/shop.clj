;; The language matrix's Clojure program (tests/language_matrix.rs): every
;; Clojure concept the debugger must show, bound before the STOP line; what
;; each must look like is concepts.json next to this file.
(ns shop)

(defrecord Order [id customer])

(defn total [items]
  (loop [i 0 sum 0] ; INTO
    (if (< i (clojure.core/count items))
      (recur (inc i) (+ sum (nth items i))) ; LOOP
      sum)))

(defn -main []
  (let [count 3
        price 12.5
        vip true
        name "VIP-7"
        nickname nil
        items [10 20 30]
        readOnly '("a" "b")
        roles #{"admin" "dev"}
        prices {"tea" 4}
        status :paid
        order (->Order 7 "ann")
        half 1/2
        counter (atom 5)
        square (fn [x] (* x x))]
    (println "start") ; STOP
    (let [t (total items)] ; CALL
      (println name t count price vip nickname readOnly roles prices status order half @counter (square 2))))) ; AFTER

(-main)
